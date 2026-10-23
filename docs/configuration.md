# Configuration

Configuration belongs to the executing machine. Local CLI sessions capture
the invoking shell's tool environment; remote sessions use their server's
environment. A running server does not inherit later shell exports.

## Paths

| Variable | Default | Purpose |
| --- | --- | --- |
| `EV_HOME` | `~/.ev` | Settings, provider configuration, personal instructions and skills |
| `EV_STATE` | `~/.local/state/ev` | Server state, session logs, memory, managed workspaces |
| `CODEX_HOME` | `~/.codex` | External Codex CLI login read by ev |

`$EV_HOME/settings.json` contains machine settings such as projects, SSH workers,
Tailscale, and memory. For example, to keep a server off Tailscale while leaving
memory enabled:

```json
{
  "tailscale": false,
  "memory": true
}
```

Merge these fields with existing settings; replacing the file would remove
other configuration. Use [projects](projects.md) and [remote machines](remote.md)
for those schemas. Provider connections and role defaults belong in
`providers.json`, managed through [Providers and Defaults](providers.md).

## Environment

Set these variables before starting the process that owns them. Provider and
background settings use the server environment; browser discovery uses the
session environment.

| Variable | Effect |
| --- | --- |
| `EV_PROVIDER` | Overrides Work's provider connection |
| `EV_MODEL` | Overrides Work's model |
| `EV_EFFORT` | Overrides Work's reasoning effort |
| `EV_ROUTINE_MODEL` | Overrides Background's model |
| `EV_ROUTINES=off` | Disables Background and Decisions (including decision tools), not user workflows |
| `EV_JEV=on` or `off` | Overrides Decisions' enabled state |
| `EV_MEMORY=off` | Disables memory |
| `EV_VOICE` | Selects the Realtime voice |
| `EV_BROWSER_CHROME` | Absolute Chrome/Chromium path in the session environment |
| `AI_MODEL_ROUTER_KEY` | Built-in Router credential with the auto source |
| `OPENROUTER_API_KEY` | Built-in OpenRouter credential with the auto source |
| `JIRA_HOST`, `JIRA_EMAIL`, `JIRA_ACCESS_TOKEN` | Jira workflow polling credentials |

`EV_ROUTINES=off` takes precedence over enabling Decisions with `EV_JEV`.
For one session, prefer `--provider`, `--model`, `--effort`, and `--permissions`
to changing global defaults.

## Apply changes

Provider defaults saved through Settings apply to new work immediately. Existing
sessions keep their selection. SSH worker settings reload automatically; invalid
worker settings leave the last good tunnels running and produce a log diagnostic.
Removing a worker stops its tunnel, not its remote service.

For startup settings or environment changes, wait for work to finish, then run
`ev restart` from the shell with the intended environment. It refuses to replace
a server with active turns or background commands. Start a new session when
changing captured tool environment. `ev stop` can interrupt work and is not
needed for settings that already reload.

## Stored data

Under `$EV_STATE`:

| Path | Contents |
| --- | --- |
| `ev.sock`, `server.lock`, `server.log` | Local listener, process lock, diagnostics |
| `server-token`, `remotes.json` | HTTP access token and saved remote credentials |
| `sessions/` | Session event journals and attachments |
| `sessions/companions/` | Tool-free companion journals |
| `sessions/bug-reports/` | Private bug-investigation journals |
| `managed/` | Project acquisition repositories and owned workspaces |
| `project-requests/` | CLI project retry requests |
| `memory/` | Project and machine facts |
| `routines.json`, `routines/` | Workflow definitions and background results |
| `notifications.json` | Notification state |
| `view-*.json`, `view-reviews/`, `view-workbench/` | Viewer layout, shortcuts, read state, and saved drafts |

Under `$EV_HOME`, ev reads personal `AGENTS.md`, `skills/`, `settings.json`,
`providers.json`, and `mcp.json`. Credential files and `mcp-auth/` also live here.
ev does not write external CLI login or instruction files.

Session logs and exports can contain source code, command output, messages,
and private model replay. Credentials and tokens are sensitive even when their
files are private. Do not publish the state or configuration directories.
Manage journals and workspace ownership through ev, not by hand-editing files.

## Isolate an experiment

Use separate state and configuration to avoid an existing server:

```sh
mkdir -p /tmp/ev-experiment/home
EV_HOME=/tmp/ev-experiment/home EV_STATE=/tmp/ev-experiment/state \
  ev serve --tailscale=false
```

Use the same variables in clients that should connect to it. Ctrl-C stops this
foreground server. Separate paths do not sandbox tools or change the account's
access. For development builds, follow the scratch-install instructions in
[CONTRIBUTING.md](../CONTRIBUTING.md#experiments).
