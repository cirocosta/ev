# Configure ev

Each backend owns its settings, credentials, sessions, and execution environment.
A client connected to another machine uses that machine's configuration.

## Locate the active profile

| Purpose | Default | Override |
| --- | --- | --- |
| Settings and private provider files | `~/.ev` | `EV_HOME` |
| Socket, journals, and backend log | `~/.local/state/ev` | `EV_STATE` |
| External Codex login files | `~/.codex` | `CODEX_HOME` |

Use absolute paths for overrides. The CLI resolves a relative override against
its current directory, so changing directories can otherwise select another
profile.

The local socket is `$EV_STATE/ev.sock`, and automatic backend startup writes to
`$EV_STATE/server.log`. With the default paths, these are
`~/.local/state/ev/ev.sock` and `~/.local/state/ev/server.log`.

Clients and a manually started backend must use the same paths. Set them in both
terminals before connecting:

```sh
export EV_HOME="$HOME/.ev-work"
export EV_STATE="$HOME/.local/state/ev-work"
ev serve --tailscale=false
```

`ev serve` stays in the foreground. Use another terminal with the same exports
to run `ev` or `ev sessions --remote local`. Keep Unix socket paths short,
especially on macOS.

## Change backend settings

Backend settings live in `settings.json` under `EV_HOME`. Create the profile
directory before editing the file:

```sh
mkdir -p "${EV_HOME:-$HOME/.ev}"
chmod 700 "${EV_HOME:-$HOME/.ev}"
```

This is a minimal example for local-only use:

```json
{
  "tailscale": false,
  "memory": true,
  "annotations": false
}
```

Merge these keys into an existing file; it may also contain project definitions.
Restrict the file to its owner:

```sh
chmod 600 "${EV_HOME:-$HOME/.ev}/settings.json"
```

| Setting | Default | Effect |
| --- | --- | --- |
| `tailscale` | `true` | Allows the optional Tailscale listener. |
| `memory` | `true` | Allows sessions to use the shared memory store. |
| `annotations` | `false` | Enables assistant annotation instructions and recorded marks. |

These settings are read when the backend starts. Apply changes with `ev restart`
after active turns and shells finish. `ev serve --tailscale=false` overrides the
stored Tailscale setting for that process. See [Remote access](remote.md) for
network access and authentication.

## Session approvals

Native session tools read `approvals.sessions` from the executing server's
`settings.json`. All three fields default to `allow`:

```json
{
  "approvals": {
    "sessions": {
      "list_machine": "allow",
      "read_outside_tree": "allow",
      "send_outside_tree": "allow"
    }
  }
}
```

Use `ask` to require fresh human approval, even in `full-access`, or `deny` to
block an operation. `list_machine` controls each machine-listing page;
`read_outside_tree` controls reads and evidence from outside the verified task
tree; `send_outside_tree` controls outside-tree recipients. Evidence reads and
recipient sends are checked independently, including retries with frozen
excerpts. A single required approval covers all applicable `ask` policies.
Child approvals relay to the parent for a person to decide.

These settings are read once per outside-tree tool call, so changes apply without
a restart. Missing files, sections, and fields default to `allow`. Invalid JSON,
null policy objects or values, unknown session policy fields, read errors,
non-regular files, or a settings file over 1 MiB fail closed. Unrelated settings
are accepted. Verified in-tree calls do not read this policy. This does not change
passive HTTP API access or shell/file tool permissions; it is not an OS sandbox.

## Choose provider and session settings

Provider connections and role defaults live in `providers.json` under `EV_HOME`.
Without that file, the backend uses built-in connections and defaults; it does not
read provider, model, or routine fields from `settings.json`. Credentials use
separate private files. Configure them through the viewer's
settings interface or the [Providers](providers.md) guide.

The backend resolves its provider, model, and effort defaults when creating a
session. Explicit session flags override those values:

```sh
ev --provider codex --effort high --permissions ask
```

`--model` selects a model ID from that connection. The default permission mode is
`full-access`. `ask` requires approval for tools that declare an effect; it does
not change the server account's filesystem or process access.

Inside a terminal session, `/provider`, `/model`, and `/effort` change settings
for subsequent work. Existing sessions keep their recorded settings when machine
defaults change.

## Use environment overrides

The backend captures its environment at startup. `EV_PROVIDER`, `EV_MODEL`, and
`EV_EFFORT` override machine work defaults. Environment overrides appear in the
provider settings view and take precedence over saved provider defaults.

`EV_MEMORY=off` disables session memory integration. `EV_ANNOTATIONS=on` enables
annotations even if the file setting is false. Background and voice overrides
are described in [Automation](automation.md) and [Voice](voice.md).

Starting a trusted local session also passes the CLI's UTF-8 environment to its
tools. A remote session uses its execution host's environment. Its `--cwd` must be
an absolute path on that host; a local `--cwd` resolves against the client directory.

Keep provider settings and credential files private. The provider store rejects
symlinks and files accessible to other users. See [Troubleshooting](troubleshooting.md)
if a profile or credential file fails validation.
