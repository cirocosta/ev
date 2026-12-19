# Remote and server operations

Choose what moves before deploying anything:

| Use | Session, provider calls, journal | Shell and file tools |
| --- | --- | --- |
| `ev --remote buildbox` | On the server named `buildbox` | On that server |
| `ev --pod desktop-linux` | On the selected server | In that server's Docker, Kubernetes, SSH, or named MicroVM pool |
| `ev --remote vm:DIR` | In a locally supervised Linux guest | In the guest |

Combine `--remote buildbox --pod POOL` to use a pool on another server.
The session inherits the selected server's files, settings, environment,
and credentials. The client does not forward its shell environment.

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
`vm:DIR`, `local`, and `default` first, then profiles, then names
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
server's settings. This is different from an SSH *pool*:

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
commands and read or modify server memory with the server account's
authority. Direct environment injection at launch, server-local
directory/Git inputs, unlisted pools, shutdown, compute inventory,
volume pulls, full provider configuration or credentials, and MCP
administration require local access. Network clients can change
provider **role defaults**. The server refuses browser headers
(`Origin` or `Sec-Fetch-Site`) on network listeners. See the
[route access table](http-api-routes.md) rather than treating this
list as exhaustive.

## Configure providers on the server

A connection binds an adapter, ID, and model list. A role chooses a
connection and a model. **Work** is the default for new sessions;
`ev --provider ID --model MODEL --effort LEVEL` overrides it for one
session. **Background** handles title/summary and memory proposals;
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

## Managed workspaces and volumes

Use `--cwd` to work in an existing directory. Use `--input` for a managed
copy the server owns, including when you want to protect your checkout.
Inputs and `--cwd` are mutually exclusive. Each `NAME=SOURCE` is copied
into its own subdirectory; this means the repository's `AGENTS.md` and
skills are not at the volume root and are not loaded automatically.

```sh
ev --remote buildbox --input app=git:https://github.com/cirocosta/ev.git#main "run the tests"
ev --input app=volume:HANDLE/app "continue from this closed session's copy"
```

Sources are `git:URL#BRANCH[#COMMIT]`, `volume:HANDLE[/PATH]`,
`dir:PATH` and GitHub inputs `github-pr:URL` or `github-issue:URL`.
A PR provides a checkout under `NAME/checkout`; an issue provides
`NAME/issue.json`. Use a Git input too if an issue task needs a checkout.
Local path and `file://` Git inputs, and all `dir:` inputs, require
the local socket. Directory inputs respect Git ignores. A `volume:`
source must have no open session owning or using it and no pending
failed pod export. Close the owning session again if its export failed.
A new volume becomes visible only after all inputs finish.

Without an explicit input, `--pod` copies the current directory to
`checkout`. With a remote server the CLI uploads it first (respecting
Git ignores) and removes the temporary volume once the session has its
copy. Use a project directory, not your home or its ancestor.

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

## Pods and compute pools

The server keeps the journal, model calls, and approvals. Only
`shell`, `experiment`, and the ordinary file tools execute in the
pod; other tools stay on the server. The static worker communicates
over provider exec or, for MicroVMs, vsock. Regular pools do not
inherit the server's environment, SSH keys, or provider credentials.
They get pool `env` and the server account's Git author name and email.

Put pools in the server's `settings.json`:

```json
{
  "compute": {
    "desktop-linux": {"provider": "docker"},
    "gpu": {
      "context": "prod-cluster",
      "image": "ghcr.io/example/train:1",
      "cpu": "8", "memory": "32Gi", "disk": "100Gi",
      "idle": "30m",
      "labels": {"gpu": "l4", "arch": "amd64"},
      "spec": {"nodeSelector": {"pool": "gpu"}}
    }
  }
}
```

On the server, run `ev compute --refresh` to check pool configuration
and provider reachability. It does not reserve capacity. Then try:

```sh
ev --pod desktop-linux "run the tests"
ev --on gpu=l4,arch=amd64 "run the training job"
ev --pod gpu --image rust:1.90 "build the crate"
```

Labels select the first matching pool by name with no fallback on
failure; `explicit: true` excludes label selection. Without
`--input`, a supported devcontainer image hint can set the image for
container pools unless you pass `--image`. Unknown pool fields fail.
Ordinary pool changes reload without a restart. See
[pools.rs](../crates/ev-session/src/pods/pools.rs) for all fields.

| Provider | Needs on the server | Isolation and failure cues |
| --- | --- | --- |
| Docker | Docker CLI and reachable context | No host worktree mount, no extra swap or `NET_RAW`; CPU/memory limits, no enforced disk limit. Check `docker version` and image pull. |
| Kubernetes | kubectl context, pod create/read/exec/delete; namespace create if missing | Default namespace `ev`, no service-account token, default seccomp, no escalation or `NET_RAW`, CPU/memory/disk limits. Check context, namespace permissions, and image-pull errors. |
| SSH | Linux host with `setsid`, `nohup`, `tr`, `flock`, and `grep`; verified host key, batch login, quiet shell | A directory in the remote account; no process, filesystem, CPU, or memory isolation. Inspect login and required utilities. |

Containers and cluster pods are not a boundary against a hostile image
or cluster. By default EV does not restrict container/pod networking,
and tools run as the image user, often root. Mounts grant whatever
access the configured volume or claim provides.

### Checkpoints, idle removal, and close

EV considers checkpointing after a turn that may have modified the
workspace or left a command running; read-only turns usually skip it.
If the instance disappears, the next tool starts one from the most
recent successful server copy. Work after that checkpoint can be lost.
An idle pool may remove an instance only when no turn, queued input,
or shell command is active. It checkpoints pending changes first. A
daemon restart does not rearm existing idle timers; a later turn can.

`ev close ID` saves the final workspace before removing the pod. If
the copy fails, EV keeps the pod and another close retries. Only use
`ev close --discard-workspace ID` when you intend to lose changes
not in the server volume. For regular pools `ev pod ID` opens a
login shell using the local provider CLI. A remote Kubernetes pod
needs its context on that client; Docker and SSH pods require the
server's machine. Do not infer that a running pod has a current copy:
verify expected files in the committed volume before deleting it.

## Worker bundles

Pods need the static worker. A plain `make install` does not include it,
and a pod session then fails with `pods need the static workers: run make
install INSTALL_WORKERS=1, or set EV_POD_WORKER for the server`.

| Command | Effect |
| --- | --- |
| `make workers` | Cross-compiles `ev` in Docker for `linux-amd64`, `linux-arm64`, `darwin-amd64`, and `darwin-arm64`, and prints the directory that holds them. |
| `make install INSTALL_WORKERS=1` | Runs that build, then installs the workers in `ev-workers/<bundle-id>/` beside the installed `ev`. |
| `make install WORKER_ARTIFACTS=DIR` | Installs a bundle from a directory that `make workers` printed. |

Compiling workers needs a running Docker. Installing complete
prebuilt artifacts does not. For development, set `EV_POD_WORKER`
in the server's environment to use one static Linux `ev` instead of
the installed bundle.

## MicroVMs

### Whole session in a local guest

On a Linux KVM host, use `ev vm doctor` to check prerequisites;
automatic guest preparation requires x86-64. `ev vm up` supervises
a full guest server in the foreground. In another terminal, wait
for `ev vm: guest ready`:

```sh
ev vm up --state "$HOME/vm/one"
# In the other terminal:
ev --remote "vm:$HOME/vm/one" "run the tests"
ev vm shutdown --state "$HOME/vm/one"
```

By default that guest only brings up loopback. Prefer `shutdown`:
`ev vm stop` and Ctrl-C kill the VMM without syncing the guest.
`ev vm status` shows the state; use `ev vm recover` for an
interrupted launch only after the recorded VMM is no longer alive.
`ev vm run` uses custom assets and does not expose the guest EV
client socket. See `ev vm --help` and
[vm.rs](../crates/ev-cli/src/vm.rs).

### Named MicroVM pool pilot

A named pool moves only tools; a Mac can connect to the Linux server
over the normal authenticated API. It is explicit-only, with no label
or default admission, arbitrary OCI image, guest networking, or
`ev pod ID` login. Use matching pilot builds. The Linux x86-64
host needs hardware virtualization, writable `/dev/kvm` for its
service account, systemd user services with cgroup v2, and bubblewrap.
Use separate `EV_HOME`, short `EV_STATE`, and test credentials:
the Firecracker vsock path must fit under 108 bytes.

Use trusted offline Firecracker, kernel, and ext4 assets pinned by
SHA-256. A supervisor guest is not an `ev vm up` image. The init
script must mount procfs (the supervisor reads the host-injected
generation from `/proc/cmdline`), provide writable `/data` without
a preexisting `/data/ev-microvm`, mount unified cgroup v2 with
writable child `cgroup.kill`, then run the matching
`ev worker microvm-supervisor` as root. Use a kernel with virtio-vsock
and an executable `ev` (mode 0755); tools run as UID 1000.
Set `init=` to your init script unless it is `/sbin/init`.

Example `settings.json` (substitute actual paths and SHA-256 sums).
Restart to accept the pins; ordinary settings reload does not enroll
a new MicroVM pool:

```json
{
  "compute": {
    "pilot": {
      "provider": "microvm",
      "explicit": true,
      "idle": "10s",
      "microvm": {
        "version": 1,
        "worker_version": 2,
        "slots": 1,
        "disk_bytes": 1073741824,
        "vm": {
          "cpus": 1,
          "memory_mib": 256,
          "boot_args": "console=ttyS0 reboot=k panic=1 pci=off root=/dev/vda rw init=/init",
          "firecracker": {"path": "/opt/pilot/firecracker", "sha256": "<sha256>"},
          "kernel": {"path": "/opt/pilot/vmlinux", "sha256": "<sha256>"},
          "rootfs": {"path": "/opt/pilot/supervisor.ext4", "sha256": "<sha256>"}
        }
      }
    }
  }
}
```

**Acceptance gate.** On the isolated server run `ev compute --refresh`.
From a Mac, run `ev --remote NAME --pod pilot` against the authenticated
listener and a fixture provider. Verify the following through real
tool calls, not only a ready probe:

1. Write a known sentinel in the guest and read it back. Hold a fixture
   tool open and wait for it to signal it has started. With one slot,
   a second ID must fail with `provisioning.error.code=pool_capacity`
   without executing in either guest or host. Release the held tool.
   Explicit `--image` must fail; a devcontainer hint must not replace
   the pinned image.
2. Observe idle removal, then resume the first session and read the
   same bytes in a fresh generation. Close it and verify the bytes
   in its committed server volume. Record boot-to-ready, import, first
   tool, and export separately.
3. Separately, write a second sentinel in a fresh guest. Prevent idle
   removal, stop EV without stopping its systemd user manager, remove
   or change the pool pins, and restart with the same account and state.
   New admission under the removed or changed definition must fail.
   Close the original session and verify the bytes and slot release.

Capacity is kept in provisioning status; after a slot frees up, retry
the same ID. To change assets or slot geometry, enroll a new named pool.
Do not delete the private state while it owns guests. Removing a pool
stops new admissions, not recovery or final export of owned workloads.
If its recorded ledger is unavailable, even close with discard fails
rather than abandoning the guest. The ignored Linux fixture with
`EV_MICROVM_WORKER_CONFIG` and
`cargo test -p ev-session --lib pods::tests::microvm -- --ignored --nocapture --test-threads=1`
supplements, but does not replace, the authenticated remote journey.
See [startup ownership](../crates/ev-session/src/pods/microvm_startup.rs)
and [worker adapter](../crates/ev-session/src/pods/microvm.rs).
