# Remote machines and pods

Session work can run away from your computer in two ways. A remote is a
saved connection to the ev server on another host; that server owns the
session. A pod keeps the session on your server but runs its shell and
file tools in a Kubernetes pod, Docker container, or directory reached
over Secure Shell (SSH). Use either to work near a remote checkout, use
bigger hardware, or keep builds off your computer.
Read [Sessions](sessions.md) first.

## Mental model

The ev server, the process started by `ev serve`, owns each session: one
unit of agent work that outlives its clients. A client is the command-line
interface (CLI), the macOS viewer, or another server calling its
application programming interface (API).

| Term | Meaning |
| --- | --- |
| Machine | A reachable host that runs an ev server. |
| Remote | A saved server profile created with `ev remote add` and selected with `--remote NAME`. |
| Pod | A Kubernetes pod, Docker container, or directory reached over SSH that runs core tools: the shell, `experiment`, and file tools listed in [Pods](#pods). A session using one is a pod session. |
| Compute pool | A named entry under `compute` in the server's `settings.json` ([Settings file](providers.md#settings-file)) that configures where pods run. |
| SSH worker | An entry under `ssh_workers` in `settings.json` that connects to a machine's server through SSH. |
| Worker | The `ev worker` process that the server installs in a pod to run core tool calls. For an SSH pool, the pod is a directory on that host. It is distinct from an SSH worker settings entry. |

Clients reach other servers through saved profiles, SSH machines, or peers
on [Tailscale](https://tailscale.com), a private network linking devices.
For SSH, the local server creates a tunnel socket: a local Unix socket
forwarded over SSH to the target server's socket. Servers also call each
other when sessions delegate work to child sessions with `subagent`; read
[Subagents](subagents.md) for the `machine` parameter.

```mermaid
flowchart LR
    C["CLI or viewer"] -->|"Local API"| L["Local server"]
    C -->|"CLI --remote PROFILE, bearer token"| R["Saved profile's server"]
    L -->|"Delegate to saved profile, bearer token"| R
    T["Tailscale peer's server"]
    C -->|"CLI --remote MACHINE, same Tailscale user, no token"| T
    L -->|"Delegate over Tailscale, same Tailscale user"| T
    L -->|"SSH tunnel to server socket"| S["SSH machine's server"]
    C -->|"CLI --remote ssh:NAME via tunnel socket"| S
    L -->|"Place core tools"| P["Compute pool"]
    R -->|"Place core tools"| P
    P -->|"Kubernetes, Docker, or SSH"| W["Pod running ev worker"]
```

Connection handling: [app.rs](../crates/ev-cli/src/app.rs).

## Remote servers

Start a server with `ev serve --listen ADDR`, replacing `ADDR` with a numeric
Internet Protocol (IP) address and port. `--listen` is a flag, not a settings
key. It serves plain Hypertext Transfer Protocol (HTTP) over Transmission
Control Protocol (TCP), without encryption. Protect it with a secure tunnel
or encrypted network. Read [Reach the server](http-api.md#reach-the-server)
for listener, socket, and authentication details.

With `--listen`, the server creates or reads `$EV_STATE/server-token`, where
`$EV_STATE` is its state directory. Without `--listen`, it uses no token.
Keep the bearer token secret. See [lib.rs](../crates/ev-server/src/lib.rs).

The `tailscale` setting defaults to `true`. When Tailscale runs, the server
attempts to listen on its address and admits devices of the same Tailscale
user without a bearer token. From such a device, run the CLI with
`--remote MACHINE`, where `MACHINE` is a name from `ev machines`; no profile
is needed. Read [Machines](#machines). Set `"tailscale": false` or start
`ev serve --tailscale=false` to disable that listener. The flag overrides
the setting without disabling an explicit `--listen` address.

Save a profile with `ev remote add NAME --url URL --token-stdin [--default]`.
Profiles store URLs and tokens in the client's `$EV_STATE/remotes.json`.
`--default` selects the profile for `--remote default`. Adding a profile
when no default exists makes it the default; removing the default clears it.
Omitting `--remote`, or using `--remote local`, selects the local server.
`--remote NAME` checks profiles before the names in `ev machines`. It also
matches a machine name's part before its first dot.

This illustrative example assumes SSH access to `buildbox`, a server there
started with `ev serve --listen 127.0.0.1:7448`, the default state directory,
and a checkout at `/srv/project`. Replace the host, ports, paths, and
profile name with your values. First keep a tunnel open in one terminal:

```sh
ssh -N -L 17448:127.0.0.1:7448 buildbox
```

In another terminal, read the token securely and save the profile:

```sh
# read the server token over SSH; send API requests through the tunnel
ssh buildbox cat .local/state/ev/server-token |
  ev remote add buildbox --url http://127.0.0.1:17448 --token-stdin
ev remote list
ev --remote buildbox --cwd /srv/project "Inspect the checkout"
ev sessions --remote buildbox
ev remote remove buildbox
```

Removing a profile does not archive sessions. Stop the tunnel with Ctrl-C
when done. Profile handling: [remote.rs](../crates/ev-cli/src/remote.rs) and
[remotes.rs](../crates/ev-client/src/remotes.rs).

## Machines

Run `ev machines` to refresh the local server's list: the local machine,
Tailscale devices, and configured SSH machines. Rows show name, operating
system, build, and URL or Unix socket; devices without compatible servers
can have no endpoint. Saved remote profiles are separate from this list.

A tailnet is a Tailscale network. Discovery reads its local API, probes
eligible online peers on ports 7448 through 7457, and checks server API
compatibility. A peer answers only if its own listener admits your device,
which requires the same Tailscale user. If the local server has no
Tailscale listener, its list still includes `local` and SSH machines.
See [discovery.rs](../crates/ev-remote/src/discovery.rs) and
[targets.rs](../crates/ev-server/src/targets.rs).

An SSH worker needs a compatible server on the target. Its tunnel cannot
prompt for passwords, passphrases, or host-key acceptance. Set up
authentication without prompts (such as an SSH agent) and trust the host
key first. The viewer can check, start, or install that server and save
the `ssh_workers` entry; read [Panels](ev-view/panels.md).

The `ssh_workers` array allows at most 32 entries:

| Field | Meaning and constraints |
| --- | --- |
| `name` | Required, unique name, 1 to 64 bytes of lowercase letters, digits, `_`, or `-`, starting with a letter or digit; not `local`. Published as `ssh:NAME`. |
| `host` | Required SSH alias or `user@host`, 1 to 128 bytes of letters, digits, `_`, `.`, `@`, or `-`, starting with a letter, digit, or `_`. |
| `config` | Optional absolute path to an SSH configuration file on the server machine. Empty or omitted uses the normal SSH configuration. |
| `socket` | Required absolute path to the remote server's Unix socket. |

Paths are literal, at most 1024 bytes, with no colons, percent signs,
dollar signs, or control characters. `socket` also forbids backslashes.
The server watches settings and reconnects; invalid edits retain the last
valid configuration. See [tunnel.rs](../crates/ev-remote/src/ssh/tunnel.rs),
[pool.rs](../crates/ev-remote/src/ssh/pool.rs), and
[store.rs](../crates/ev-view/src/settings/store.rs).

## Pods

A pod session starts with `--pod POOL` or `--on SELECTOR`. Its server keeps
model calls, provider credentials, approvals, and the journal, its
append-only, durable session record. An approval is a person's answer to a
pending tool call. Core tools run in a pod's copy of the volume, a
server-owned directory holding the session's files.

The core tools are `shell`, `experiment`, `read_file`, `write_file`,
`edit_file`, `glob_files`, and `grep_files`, as listed by `worker::CORE` in
[worker.rs](../crates/ev-tools/src/worker.rs). Read
[Tool availability](tools.md#tool-availability) for the other tools.

Install static Linux workers with `make install INSTALL_WORKERS=1`, which
needs a running Docker engine to build them. Or set `EV_POD_WORKER` to a
static Linux `ev` binary when starting the server. The installed workers
cover `amd64` and `arm64` pods. The server's machine also needs a working
`kubectl` context, Docker engine, or SSH login for each pool's provider.
See [install.sh](../scripts/install.sh) and
[ev-remote/src/compute.rs](../crates/ev-remote/src/compute.rs).

These examples assume the `builds` pool from
[Compute pools](#compute-pools). Run them in a project directory:

```sh
ev --pod builds "Run the tests"
ev --on provider=docker,arch=amd64 --image rust:1.90 "Run the tests"
```

Use `--pod POOL` or `--on POOL` to name a pool, or
`--on KEY=VALUE[,KEY=VALUE]` to select by labels. All pairs must match. The
server picks the first matching pool in name order, without trying another
if placement fails. It supplies `provider`, `pool`, and `os=linux` labels;
`arch` requires a declared pool label. Selectors allow at most 32 pairs.
An `explicit: true` pool requires a name, not a label selector. See
[pools.rs](../crates/ev-session/src/pods/pools.rs).

A client on the server's Unix socket, such as the CLI on the same machine,
can pass `--pod NAME` a kubeconfig context absent from `compute`, using
[Compute pools](#compute-pools) defaults. For a local cluster with context
`kind-ev`, run `ev --pod kind-ev`. TCP and Tailscale callers need listed pools.

Without `--input`, the CLI copies your current directory as a named input,
a source of files for the session. It excludes Git-ignored paths only when
Git succeeds inside a checkout. Neither `--pod` nor `--on` accepts `--cwd`.
See [Inputs](sessions.md#inputs) for choosing other sources and
[Volumes](volumes.md) for storage and transfer.

`--image IMAGE` overrides the pool's image. Without explicit inputs or
`--image`, the CLI reads a literal `image` from
`.devcontainer/devcontainer.json`, falling back to `.devcontainer.json`
when the first file cannot be read. It does not build a Dockerfile or
expand variables. A detected image also overrides the pool image. With no
request image, the server uses the pool's image or `buildpack-deps:stable`.
See [devcontainer.rs](../crates/ev-cli/src/devcontainer.rs) and
[volumes.rs](../crates/ev-cli/src/volumes.rs).

A turn runs from model input through the final reply. A checkpoint copies
the pod's files back to the volume in the background after each turn. This
sequence shows `ev --pod POOL PROMPT` from pod creation to checkpoint:

```mermaid
sequenceDiagram
    participant C as CLI
    participant S as Server
    participant P as Pool provider
    participant W as Pod worker
    C->>S: ev --pod POOL PROMPT
    S->>P: Create the pod
    P-->>S: Pod ready
    S->>W: Install worker and copy volume into pod
    loop Model turn
        S->>W: Run core tool calls
        W-->>S: Tool results
    end
    S-->>C: Turn ends
    S->>W: Request background checkpoint
    W-->>S: Copy pod files back to volume
```

The checkpoint is not a live shared directory. Turn completion does not
wait for it; a failed copy leaves the current files in the pod. Background
commands can change files after a copy. By default, archiving the session
([Archive and delete](sessions.md#archive-and-delete)) stops shells, copies
files back, and removes the pod. If the final copy fails, the server keeps
the pod for a retry. See [pods.rs](../crates/ev-session/src/pods.rs) and
[runtime.rs](../crates/ev-session/src/runtime.rs).

Run `ev pod [--remote NAME] ID`, where `ID` is the pod session's ID, for a
shell in its working directory via local `kubectl`, Docker, or SSH. For
remote Kubernetes sessions, your kubeconfig needs the same context; for
remote Docker or SSH, run it on the server. It does not recreate a pod
removed by its pool's `idle` timeout ([Compute pools](#compute-pools)); the
next tool call does. See [ev-cli/src/pod.rs](../crates/ev-cli/src/pod.rs).

## Compute pools

Set `compute` in the server's `$EV_HOME/settings.json`. `$EV_HOME` is its
configuration directory; read [Settings file](providers.md#settings-file).
This illustrative document defines a Docker pool on the `default` context:

```json
{
  "compute": {
    "builds": {
      "provider": "docker", "context": "default", "image": "rust:1.90",
      "labels": {"arch": "amd64", "purpose": "build"},
      "cpu": "2", "memory": "4Gi", "disk": "20Gi",
      "env": {"CARGO_TERM_COLOR": "always"}, "idle": "30m"
    }
  }
}
```

| Field | Default and behavior |
| --- | --- |
| `provider` | `kubernetes`; also accepts `docker` and `ssh`. This selects compute, not a model provider. |
| `context` | Defaults to the pool name. A kubeconfig context, Docker context, or SSH alias or `user@host`; 1 to 253 bytes without whitespace or control characters. |
| `namespace` | `ev`; Kubernetes only. A lowercase Domain Name System (DNS) label of at most 63 bytes. |
| `labels` | Empty object. Selector keys and values are 1 to 63 bytes of lowercase letters, digits, `.`, `_`, `/`, or `-`, starting and ending with a letter or digit. `provider`, `pool`, and `ev.*` keys are reserved. `os` must be `linux`; `arch` must be `amd64` or `arm64`. |
| `explicit` | `false`. If `true`, exclude the pool from label selection. |
| `image` | `buildpack-deps:stable`. One nonempty reference, at most 512 bytes, without whitespace or a leading `-`. SSH uses the machine's installed tools, not an image. |
| `cpu` | `"2"`. Processor quantity; Docker requires at least `10m` (0.01 core). SSH does not enforce it. |
| `memory` | `"4Gi"` (4 GiB). Docker requires at least `6Mi` (6 MiB). SSH does not enforce it. |
| `disk` | `"20Gi"` (20 GiB). Kubernetes disk limit. Copy-back uses the parsed byte quantity, or a 64 GiB ceiling if parsing fails. Docker and SSH do not enforce a filesystem quota. |
| `mounts` | Empty object. Absolute pod paths to existing Kubernetes persistent volume claims or Docker volumes. Not supported for SSH; paths must not overlap `/ev` or the server's state directory. |
| `env` | Empty object. Environment variables to set in the pod. |
| `spec` | Empty object. Kubernetes-only placement fields, restricted to `POD_SPEC_FIELDS` in [event.rs](../crates/ev-protocol/src/event.rs), listed next. |
| `idle` | Unset: no idle deletion. Positive integer duration with `s`, `m`, or `h`, such as `"30m"`. |

Pool names are at most 253 bytes, nonempty, without whitespace, control
characters, `=`, or `,`. Unknown fields are rejected. Resource quantity
strings are nonempty, at most 32 bytes, and contain no whitespace; use
Kubernetes quantity syntax. Docker converts processor and memory quantities to
its own flags. Allowed `spec` keys are `affinity`, `imagePullSecrets`,
`nodeSelector`, `priorityClassName`, `runtimeClassName`, `schedulerName`,
`tolerations`, and `topologySpreadConstraints`.

An idle timeout deletes the pod only when no turn, queued work, or shell
command is running. The next tool call restores it from the volume.
Inspect pools with `ev compute [--remote NAME] [--refresh] [--json]`.
The table shows pool names, providers, contexts, open-session counts,
labels, and status. `--refresh` asks for a fresh check; `--json` avoids
truncated table fields. See
[ev-cli/src/compute.rs](../crates/ev-cli/src/compute.rs).

## Pitfalls and invariants

- An `ssh_workers` entry reaches another machine's ev server. A `compute`
  pool with `"provider": "ssh"` runs core tools in a directory on a host
  that needs no ev server.
- An SSH pod shares the account's files and processes. It does not enforce
  processor or memory limits. See
  [ssh/pod.rs](../crates/ev-remote/src/ssh/pod.rs).
- Files copied back belong to the server's volume, not your original local
  checkout. Keep credentials out of copied inputs and pod environment values.

`ev vm` starts an experimental Firecracker microVM, not a compute pool.
Read [MicroVMs](microvms.md) for setup and limitations.
