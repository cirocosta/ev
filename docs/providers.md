# Providers and models

A provider connection selects an adapter, its credentials, and an optional
endpoint. A model selects the model within that connection. Provider requests
run on the session's execution host. Configure credentials on that host.

Use [configuration](configuration.md) for paths and environment settings,
[remote access](remote.md) for host selection, and
[troubleshooting](troubleshooting.md) for connection failures.

## Choose a connection

Open **Settings > Providers**, then select the machine. Built-in connections
cover these adapters:

| Adapter | Session work | Other uses | Authentication |
| --- | --- | --- | --- |
| Codex | Yes | Background, realtime voice, dictation | Codex login |
| Claude | Yes | Hosted Claude CLI sessions | Claude CLI login |
| AI Model Router | Yes | Background text work | API key |
| OpenRouter | Yes | Background text work | API key |
| Chat Completions | Yes | Background text work | API key and endpoint |
| TypeSafe | No | Decision tools and completion audits | API key |

A connection's catalog describes models. It does not prove that your account
can use each model. The provider can reject an unavailable model.

### Codex

Install the Codex CLI and run `codex login` on the execution host. In ev's
provider settings, choose **Automatic** for the Codex connection.

ev reads `CODEX_HOME/auth.json`, or `~/.codex/auth.json` when `CODEX_HOME` is
unset. It does not refresh or rewrite that file. If the login expires or is
rejected, run `codex login` again.

### Claude

Install the Claude CLI and run `claude auth login` on the execution host.
Choose **Automatic** for the Claude connection.

The built-in Claude choices are `claude-sonnet-5-5`, `claude-opus-5-5`, and
`claude-haiku-5-5`. Select a full, versioned model ID and an explicit effort
(`low`, `medium`, or `high` in provider settings). ev always passes both to the
CLI; it does not use the CLI's default model or effort. Provider settings reject
the CLI picker aliases `default`, `opus`, `sonnet`, `haiku`, and `fable` as
Claude models.

Claude sessions use the Claude CLI's native tool loop. ev supplies a permission
bridge and disables the CLI's background tasks and inherited MCP servers.
ev's own browser, computer, and MCP tool catalog is not injected into this loop.

Each turn starts the CLI with the conversation so far, quoted as transcript
blocks. A later turn repeats the earlier blocks unchanged, so the CLI's prompt
cache covers them.

### API keys and custom endpoints

In **Providers**, use **Set key** to save a key. The key field is write only.
To use an OpenAI-compatible service, choose **Add Chat Completions**, enter a
connection ID, endpoint, and model, then save a key for that connection.

Custom endpoints must use HTTPS, or HTTP on a loopback address. URLs cannot
contain credentials, a query, or a fragment. Only the Chat Completions adapter
accepts a custom endpoint; other adapters use their fixed endpoints.

The built-in AI Model Router and OpenRouter connections can use
`AI_MODEL_ROUTER_KEY` and `OPENROUTER_API_KEY` in **Automatic** mode. A custom
Chat Completions connection needs a saved key. An explicit saved key or
**Log out** selection prevents fallback to an environment key.

For Anthropic models on OpenRouter (`anthropic/...`) and the AI Model Router
(`claude-...`), requests mark prompt cache breakpoints with `cache_control`.
If an endpoint refuses that field, ev sends the request again without it and
leaves it out for that endpoint until the server restarts.

Saved keys are bound to the connection's adapter and endpoint. After changing
that destination, select authentication again. Provider configuration and auth
files are private files under `EV_HOME`; configuration snapshots omit keys.

Remote settings allow default selection, but connection and login management
require the trusted local interface on that machine. See [HTTP API](http-api.md)
for the management routes.

## Select session work

Set the default connection and model under **Settings > Defaults**. To override
them for a new session:

```sh
ev --provider codex --model gpt-6.1-sol --effort low
```

The provider flag names a connection ID. It does not name an arbitrary adapter.
In an interactive terminal session, use:

```text
/provider codex gpt-6.1-sol
/model gpt-6.1-sol
/effort low
```

Model and effort support depend on the adapter. A setting change applies to
new work; work already running keeps its captured selection.

## Configure roles

Defaults assign connections independently for these roles:

| Role | Purpose | Constraints |
| --- | --- | --- |
| Work | Main session turns | Must remain enabled |
| Background | Background model work | Positive budget when enabled |
| Decisions | Decision tools and completion audits | TypeSafe; positive budget when enabled |
| Realtime | Spoken conversation | Codex; `gpt-live-1-codex` |
| Dictation | Speech to draft text | Codex; no model selection |

Background and decision budgets limit hourly invocations for those roles. They
are separate from a session goal's token budget. Decisions start disabled.
Voice roles do not have to use the same connection as the session's work role.

Environment overrides include `EV_PROVIDER`, `EV_MODEL`, and `EV_EFFORT` for
work; `EV_ROUTINE_MODEL` for background; and `EV_VOICE` for the realtime voice.
`EV_ROUTINES=off` disables background and decisions. `EV_JEV=on` or `off`
controls decisions unless routines are disabled.

## Model metadata and compaction

Use `EV_HOME/models.json` to override metadata for the built-in Codex connection.
For another connection ID, use `EV_HOME/models-ID.json`. Each file contains an
array of model records. For example:

```json
[
  {
    "id": "my-model",
    "context_tokens": 128000,
    "vision": true,
    "auto_compact_tokens": 96000
  }
]
```

`context_tokens` describes the context window. `vision` controls image support.
`auto_compact_tokens` sets the compaction threshold; ev bounds it to leave room
for the next turn. OpenRouter can fetch model metadata and apply local overrides
on top. These files describe a model; they do not grant access or alter its
server-side limits.

See [sessions](sessions.md) for compaction and [voice](voice.md) for audio setup.

## Implementation references

- [Connection schema and roles](../crates/ev-protocol/src/providers.rs)
- [Configuration, role validation, and auth selection](../crates/ev-provider/src/config.rs#L27)
- [Codex credential handling](../crates/ev-provider/src/auth.rs)
- [Claude CLI adapter](../crates/ev-provider/src/claude.rs)
- [Model metadata and compaction budgets](../crates/ev-provider/src/catalog.rs#L83)
