# Providers and defaults

Configure providers on the machine that runs your sessions. In ev-view, open
**Settings...** (Cmd-,), then select **Providers** or **Defaults** and choose
that machine. These settings belong to its ev server, not to a project or to
the viewer connecting to it.

## Connect a provider

Use **Providers** to select a connection, configure its models, and choose its
credential source. You can use an existing CLI subscription or bring an API key:

| Provider | Setup on the executing machine | Capabilities |
|---|---|---|
| Codex | Run `codex login`; ev reads the existing subscription login | Sessions, background text, realtime voice, dictation |
| Claude Code | Install `claude` and run `claude auth login` | Sessions through Claude Code's own tools |
| AI Model Router | Save a router API key; the server also needs access to the router's network | Sessions, background text |
| OpenRouter | Save an OpenRouter API key | Sessions, background text |
| Chat Completions | Add a connection with a base URL, model IDs, and an API key | Sessions, background text |
| Typesafe | Save a Typesafe API key for Jev | Completion auditing |

For **Chat Completions**, supply the API base URL, such as
`https://api.example.com/v1`, not the `/chat/completions` endpoint. ev appends
that path. HTTPS is required except for loopback HTTP, such as
`http://localhost:8080/v1`. URLs cannot contain credentials, query parameters,
or fragments. Choose a tool-calling model for session work. A model ID is
required for Chat Completions assignments; you can enter custom model IDs for
session and background text providers.

The connection ID is the name used by `--provider` and `/provider`. The built-in
session IDs are `codex`, `claude`, `ai-model-router`, and `openrouter`.

### Credentials

Keys are write-only in Settings: ev does not return saved keys to the viewer.
Keep them out of prompts, project files, and base URLs. Credential status reports
local presence and source, not a successful request to the provider. In
particular, check Claude's external login with `claude auth status`.

Credential sources have these meanings:

- `auto`: use the external CLI login for subscriptions. For built-in API-key
  connections, use the supported environment or legacy credential source.
  Custom connections need their own saved key; they do not inherit a built-in key.
- `key`: use the key saved for this connection. This source is not available for
  Codex or Claude Code subscriptions.
- `logged-out`: disconnect this connection in ev. It does not log out the external
  CLI or revoke the provider's credentials. ev does not silently fall back to an
  environment key or CLI login. Select `auto` or save a new key to reconnect.

For the built-in router and OpenRouter connections, `auto` supports
`AI_MODEL_ROUTER_KEY` and `OPENROUTER_API_KEY` in the server's environment.
An explicitly selected legacy key takes precedence over that environment.
Changing an already-running server's environment requires restarting it.

## Assign defaults

Use **Defaults** to assign a compatible connection and model to each role.
Compatibility follows the provider's advertised capability, not just its model
name.

| Role | Used for | Required capability |
|---|---|---|
| Work | Default provider, model, and effort for new sessions | `session` |
| Background | Automatic session labels, summaries, and memory consolidation | `text` |
| Decisions | Completion audits, including goal completion checks | `completion-audit` |
| Realtime | Spoken conversations with a session | `realtime` |
| Dictation | Speech-to-text input | `transcription` |

Work stays enabled. You can disable the other roles. Enabled Background and
Decisions roles require a positive hourly call budget. Effort applies where the
provider supports it; Claude Code and Chat Completions providers do not receive
ev's effort setting. Realtime also selects a voice.

Currently, only Typesafe's Jev supplies Decisions. Only Codex supplies Realtime
and Dictation: Realtime uses `gpt-live-1-codex`, and Dictation has no selectable
model. Background does not choose the model for conversation compaction or for
your own scheduled routine chats. Compaction belongs to the session provider;
scheduled routine chats use the executing server's Work default.

Choose **Save** to persist edits. Changes apply to the next task or audio
attachment, not to work already running. Work defaults apply to new sessions;
existing sessions keep their selected provider, model, and effort. Use
`/provider NAME [MODEL]`, `/model NAME`, or `/effort LEVEL` to change an existing
session from its next turn. Retained session tabs refresh model choices and goal
availability when you return from Settings, select the tab, or reactivate the
window. Changes from another client appear on that next refresh.

If another client changes the configuration before you save defaults or
credentials, reload and review your edits before trying again. A key submission
cannot follow a concurrent change to its connection's endpoint.

### Other machines and overrides

You can inspect a remote machine's providers and edit its Defaults through an
authenticated connection. Connections, endpoints, model catalogs, and credentials
are editable only locally on the executing machine. Open ev-view there to manage
them. An older server without provider settings needs an upgrade; the viewer does
not substitute your local configuration.

Server environment overrides remain supported: `EV_PROVIDER`, `EV_MODEL`, and
`EV_EFFORT` override Work; `EV_ROUTINE_MODEL` overrides Background's model;
`EV_JEV=on` or `off` overrides Decisions; and `EV_VOICE` overrides the realtime
voice. `EV_ROUTINES=off` disables both Background and Decisions. Settings reports
active override names separately from saved defaults. Saving defaults does not
remove these overrides.

## Storage and migration

The executing machine stores connections and role defaults in
`~/.ev/providers.json`, and credentials or disconnect markers in separate
`~/.ev/provider-ID-auth.json` files. `$EV_HOME` replaces `~/.ev`. These are private
regular files; ev rejects unsafe permissions and writes them with mode `0600`.
Keys do not belong in `providers.json`.

Until `providers.json` exists, ev seeds the configuration from legacy
`settings.json` provider/model/effort and routine settings and the existing model
catalogs. The legacy `routines.provider` selects the initial Background connection.
Reading settings does not write a migration. The first configuration
save makes `providers.json` authoritative: later edits to those legacy settings
or catalogs do not change saved provider connections or role assignments. Other
settings, such as projects and notifications, keep their existing storage.

Built-in automatic credential lookup still accepts legacy `router-auth.json`,
`openrouter-auth.json`, and `typesafe-auth.json`. A legacy Jev `key_file` is used
only before `providers.json` exists; select its key in Providers before saving if
you used a custom location. Codex reads ev's `codex-auth.json` first, then the
Codex CLI's `auth.json` under `CODEX_HOME` (default `~/.codex`). ev never writes
the external CLI login file.

## Screenshots

These native Settings screenshots use isolated configuration and dummy API keys.
They do not show production accounts or session content.

### Providers

![Machine-local provider connections](images/ev-view-providers.png)

![Write-only API key entry](images/ev-view-provider-key.png)

### Defaults

![Separate work and background defaults](images/ev-view-defaults.png)

![Decision and audio defaults](images/ev-view-audio-defaults.png)
