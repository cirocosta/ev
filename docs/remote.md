# Remote and server operations

Choose a server with `ev --remote NAME`, for example `ev --remote buildbox`.
The session, provider calls, journal, and tools all run on that server. The
session uses the server's files, settings, environment, and credentials. The
client does not forward its shell environment.

## Before upgrading from pod or VM execution

On the previous build, finish any remaining Docker, Kubernetes, SSH pod,
MicroVM, standalone VM, or legacy managed checkout work. Archive the
sessions you still need to read, and export transcripts and copy working
files or VM results you still need. Open those copies and confirm they
contain your changes before upgrading. Keep a backup of the original
state and workspace files.

Upgrade the CLI, Desk, iOS client, and every connected server together.
API 11 adds explicit archive intent for owned workspace reclamation.
API 10 and earlier peers must not be treated as compatible.

The new server supports sessions in ordinary directories and ev-owned
volumes, including on full remote servers connected over SSH. It does not
load, archive, or delete journals that use retired ownership. Those
journals may appear as **Damaged journal** with a retired workspace error
in diagnostic or archive listings instead of appearing as usable sessions.
That does not mean the server deleted their journals or workspaces.

If you missed the export, use the previous build with a separate copy of
the old state and workspaces to recover the data. Do not start two servers
on the same state directory or edit the journals to attach them to the
new server. Bring the recovered files into a new directory or volume
session.

## Run and connect to a server

The first command that needs a local server starts it. Run `ev serve`
in the foreground to manage its lifecycle explicitly. The default
Unix socket is `~/.local/state/ev/ev.sock` (or `$EV_STATE/ev.sock`).
Settings live under `~/.ev` (or `$EV_HOME`); use the environment of the
account that actually runs the server. Only one server can own a state
directory. Use the same ev build on both machines.

On the remote machine, stop the automatically started daemon, then
bind a private, reachable address:

```sh
ev stop
ev serve --listen 10.0.0.5:7448
```

The listener writes a random token to `server-token` in the state
directory on first use, with mode `0600`. On the client:

```sh
ssh buildbox cat .local/state/ev/server-token |
  ev remote add buildbox --url http://10.0.0.5:7448 --token-stdin --default
ev sessions --remote buildbox
ev --remote buildbox --cwd /home/me/project "run the tests"
```

A successful list can be empty. A wrong token or mismatched server API
is reported as an error. A profile URL is an HTTP(S) origin without a
path. Without `--cwd` or an input, the remote session works in the
directory where its server started. To inspect or remove profiles use
`ev remote list` and `ev remote remove NAME`. `--remote` resolves
`local` and `default` first, then profiles, then names
from `ev machines`.

**The explicit TCP listener is plain HTTP.** Use a private network or a
TLS proxy. Anyone with the token can start sessions and run commands
with the server account's permissions. There is no per-user filesystem
isolation. Treat the token, local `remotes.json`, and pairing output as
secrets. To pair iOS use `ev pair` on the server or
`ev pair --remote buildbox` with a saved profile, then scan the code.
Use `--address HOST:PORT` for a wildcard bind or alternate hostname;
it does not rebind the server or test reachability. See [iOS](ios.md)
for pairing and [HTTP API](http-api.md) for transport details.

### Discovery and SSH

- **LAN:** A non-loopback `--listen` advertises `_ev._tcp` over mDNS,
  without publishing its token. `--mdns=false` or
  `"mdns": false` in settings disables advertising, not access.
- **Tailscale:** At startup EV binds the first free tailnet port
  7448–7457 when Tailscale is available. It admits devices of the
  server machine's Tailscale owner without a token, not other users
  on that tailnet. It also accepts the explicit listener's token if
  configured. Restart when Tailscale comes up after the daemon.
  Use `ev machines` then `ev --remote NAME`. Disable the listener
  with `--tailscale=false`; to keep it but stop phone announcements,
  instead use `--tailscale-announce=false` and restart.

For a full remote server reachable only by SSH, add this to the local
server's settings:

```json
{
  "ssh_workers": [
    {"name":"lab","host":"lab-box","socket":"/home/me/.local/state/ev/ev.sock"}
  ]
}
```

Run a compatible server on the SSH host. Verify its host key and a
batch-mode login before adding it. The local server rereads the setting
and keeps a private forwarded Unix socket. Check `ev machines`, then
use `ev --remote ssh:lab`. The destination trusts the forwarded
connection as local, not as a network caller.

### What a network caller cannot do

The Unix socket grants local access to the server account. Explicit TCP
and Tailscale grant network access. Network sessions can still run
commands and read or modify server state with the server account's
authority. Direct environment injection at launch, server-local
directory/Git inputs, shutdown, volume pulls, full provider configuration
or credentials, and MCP administration require local access. Network clients can change
provider **role defaults**. The server refuses browser headers
(`Origin` or `Sec-Fetch-Site`) on network listeners. See the
[route access table](http-api-routes.md) rather than treating this
list as exhaustive.

## Configure providers on the server

A connection binds an adapter, ID, and model list. A role chooses a
connection and a model. **Work** is the default for new sessions;
`ev --provider ID --model MODEL --effort LEVEL` overrides it for one
session. **Background** handles titles and summaries;
**Decisions** runs Jev; **Realtime** handles Live Voice; **Dictation**
transcribes speech. Background, Decisions, and Realtime start disabled.
Use **Settings > Defaults** to change assignments. Background and
Decisions have independent hourly budgets; `EV_ROUTINES=off` disables
both server routines.

Configure credentials on the executing server, as its service account:

| Connection | Setup |
| --- | --- |
| `codex` (default) | Run `codex login`. EV reads `$CODEX_HOME/auth.json` (default `~/.codex/auth.json`) and does not refresh it. If rejected or expired, sign in again. |
| `claude` | Put `claude` on the daemon's PATH, run `claude auth login`, and check `claude auth status`. Claude Code runs its own tools, not EV tools or MCP. |
| `openrouter`, `ai-model-router` | Save a key locally or set `OPENROUTER_API_KEY` / `AI_MODEL_ROUTER_KEY` in the daemon's environment. Restart after changing its environment. |
| Custom `chat`, additional router connections, `typesafe` | Save a credential for the exact connection. A `chat` endpoint needs streaming Chat Completions and tools; use HTTPS or loopback HTTP. `typesafe` serves Decisions. |

Saved keys take precedence. An explicit logged-out choice prevents
fallback. Saved credentials are bound to adapter and base URL; select
credentials again after changing either. Use the viewer locally, or
check status over the socket and save a key without putting it in process
arguments (Bash, curl, jq):

```bash
(
  set -euo pipefail
  sock="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
  api() {
    curl -sS --fail-with-body --unix-socket "$sock" \
      -H 'X-Ev-Client: setup' -H 'Content-Type: application/json' "$@"
  }
  settings=$(api http://localhost/v1/providers/settings)
  jq '.providers[] | {id, auth_configured, auth_source, problem}' <<<"$settings"
  revision=$(jq -er .revision <<<"$settings")
  read -rs -p 'OpenRouter API key: ' key
  printf '\n' >&2
  printf '%s' "$key" |
    jq -Rs --arg r "$revision" '{revision:$r, source:"key", key:.}' |
    api -X PUT --data-binary @- http://localhost/v1/providers/openrouter/credentials
  ev --provider openrouter "say hello"
)
```

To add a loopback Chat Completions server, take the current settings
revision and append this connection inside `config.connections` in the
request to `PUT /v1/providers/settings`:

```json
{"id":"local","name":"Local server","adapter":"chat","base_url":"http://127.0.0.1:8080/v1","models":["my-model"]}
```

Then save the credential against `/v1/providers/local/credentials` using
the new settings revision and test `ev --provider local "say hello"`.
Do not blindly replace other connections.

The server keeps connection definitions in `providers.json`, saved
credentials in `provider-<id>-auth.json`, and general settings including
pools in `settings.json`. See [provider routes](http-api-routes.md) and
the [provider catalog](../crates/ev-provider/src/catalog.rs) for current
schema and model defaults.

## Session volumes

Use `--cwd` to work in an existing directory. Use `--input` to copy sources
into an ev-owned volume instead of working on the originals.
Inputs and `--cwd` are mutually exclusive. Each `NAME=SOURCE` is copied
into its own subdirectory; this means the repository's `AGENTS.md` and
skills are not at the volume root and are not loaded automatically.

```sh
ev --remote buildbox --input app=git:https://github.com/cirocosta/ev.git#main "run the tests"
ev --input app=volume:HANDLE/app "compose a retained or imported source volume"
```

Sources are `git:URL#BRANCH[#COMMIT]`, `volume:HANDLE[/PATH]`,
`dir:PATH` and GitHub inputs `github-pr:URL` or `github-issue:URL`.
A PR provides a checkout under `NAME/checkout`; an issue provides
`NAME/issue.json`. Use a Git input too if an issue task needs a checkout.
Local path and `file://` Git inputs, and all `dir:` inputs, require
the local socket. Directory inputs respect Git ignores. A `volume:`
source must have no open session owning or using it. A newly archived
session-owned workspace is reclaimed, so publish commits or copy useful
files before closing it. Retained historical or independently imported
volumes remain valid sources. A new volume becomes visible only after all
inputs finish.

The CLI prints the session ID before preparation. Disconnecting does
not cancel accepted work. Retry with `--id ID` and the same effective
settings and inputs: the server can resume a recorded launch instead
of following a newer commit or replacing a filled volume. Launch
environment variables are not journaled; a restart uses the server
process environment.

```sh
ev volumes --remote buildbox
ev volumes show HANDLE --remote buildbox
ev volumes export HANDLE --remote buildbox > work.tar
ev volumes pull buildbox HANDLE
```

Export only a settled volume; discard the tar file if the command
fails. Pull runs from the destination's local socket and uses
**that server's** profiles, machine list, and credentials. Closing
a remote session prints the pull command. The committed files are at
`$EV_STATE/volumes/live/HANDLE/data` (using the default state directory
when unset). Preserve them before `ev sessions delete ID`: closing
keeps the volume, deleting the session removes it. Use
`ev volumes remove HANDLE` only for an unowned volume with no active
users or readers. See [Sessions](sessions.md) for session lifecycle.

## Worker bundles

SSH bootstrap needs a verified worker bundle for the target platform. If you
run a compatible server on the SSH host yourself, the tunnel needs no bundle.

| Command | Effect |
| --- | --- |
| `make workers` | Cross-compiles `ev` in Docker for `linux-amd64`, `linux-arm64`, `darwin-amd64`, and `darwin-arm64`, and prints the directory that holds them. |
| `make install INSTALL_WORKERS=1` | Runs that build, then installs the workers in `ev-workers/<bundle-id>/` beside the installed `ev`. |
| `make install WORKER_ARTIFACTS=DIR` | Installs a bundle from a directory that `make workers` printed. |

Compiling workers needs a running Docker engine. Installing complete prebuilt
artifacts does not. The bundle contains full `ev` executables.
