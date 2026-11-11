# Remote work

By default, a session lives on the ev server on your machine and its tools
run in your account there. This guide covers three ways to move part of
that work somewhere else.

| You want | Use | What moves |
| --- | --- | --- |
| The whole session on another machine that you run | A remote server or a discovered machine, with `--remote NAME` | The session, its journal, model calls, and tools |
| Only the tools in a container, a cluster, or a scratch directory on another host | A pod, with `--pod POOL` or `--on ...` | Shell and file tools; the session stays on the server |
| The whole session inside a local virtual machine | [MicroVMs](microvms.md), with `--remote vm:DIR` | The session, inside the guest |

The smallest example of each of the first two:

```sh
ev --remote buildbox "run the tests"          # session on machine buildbox
ev --pod desktop-linux "run the tests"        # tools in a Docker container
```

The second command assumes that the server's settings list a pool named
`desktop-linux`; see [Compute pools](#compute-pools).

With `--remote`, your client talks to the other server directly. Your
local server only finds the machines and keeps the SSH connections:

```mermaid
flowchart LR
    C["ev on your machine"]
    L["your local server"]
    R["server started with --listen"]
    T["server on a tailnet machine"]
    W["server on an SSH worker"]
    C -->|"asks for the machines"| L
    C -->|"HTTP with a token"| R
    C -->|"HTTP over Tailscale"| T
    C -->|"socket forwarded over SSH"| W
```

A session on another server uses that server's settings, provider
credentials, and files, not yours. Your shell's environment variables are
not sent to it.

## Remote servers

A remote server is an ev server that you reach over HTTP with a token.

**Anyone who holds the token can start sessions on that server, and those
sessions run commands with the access of the account that runs it. The
listener speaks plain HTTP. Put it on a network you trust, or behind a
proxy that adds TLS.**

1. On the remote machine, stop the automatically started server with
   `ev stop`. One state directory has one server.
2. Start a server with a TCP listener:

   ```sh
   ev serve --listen 10.0.0.5:7448
   ```

   `--listen` takes an IP address and a port. On first use, the server
   writes a random token to the file `server-token` in its state directory
   (`~/.local/state/ev` unless `EV_STATE` names another), with mode `0600`.
3. On your machine, save a profile. The token is read from standard input,
   so it does not appear in your shell history:

   ```sh
   ssh buildbox cat .local/state/ev/server-token |
     ev remote add buildbox --url http://10.0.0.5:7448 --token-stdin --default
   ```

4. Use it:

   ```sh
   ev --remote buildbox "explain this repository"
   ev sessions --remote buildbox
   ```

A remote session cannot see your files. Without `--cwd`, it works in the
directory where the remote server was started. Pass `--cwd` with an
absolute path on that machine, or give the session inputs with `--input`
(see [Volumes](volumes.md)).

`ev sessions --remote buildbox` is the check: it prints the sessions, or
nothing, when the profile works. Failures name the profile:

| Message contains | Cause |
| --- | --- |
| `missing or wrong token` | The token is not the one in the remote `server-token` file. |
| `server API N is incompatible with API M` | The two machines run different ev builds. Install the same build on both. |
| `no default remote is configured` | You passed `--remote default` and no profile is the default. |

| Command | Effect |
| --- | --- |
| `ev remote add NAME --url URL --token-stdin [--default]` | Saves or replaces a profile. The first profile becomes the default. |
| `ev remote list` | Prints each profile's name and URL; `*` marks the default. |
| `ev remote remove NAME` | Deletes a profile. If it was the default, no profile is the default afterward. |

The URL must be an `http` or `https` origin without credentials, a path, a
query, or a fragment. A name cannot be `local`, contain whitespace, or
start with `vm:`. The token is 1 to 4096 bytes of printable ASCII without
spaces. Profiles are stored with their tokens in `remotes.json` in your
local state directory, with mode `0600`.

`--remote` resolves its value in this order:

| Value | Server |
| --- | --- |
| `vm:DIR` | The guest of the microVM whose state directory is `DIR` |
| empty or `local` | Your local server |
| `default` | The default profile |
| a profile name | That profile |
| any other name | The machine of that name from `ev machines` |

A name that matches nothing fails with `no machine "NAME"; ev machines
lists them`.

## Machines on your tailnet

[Tailscale](https://tailscale.com) is a private network (a tailnet)
between your devices. When Tailscale runs on a machine, the ev server
there also listens on the machine's Tailscale address, on the first free
port from 7448 to 7457. This is on by default. Turn it off with
`ev serve --tailscale=false` or `"tailscale": false` in
`~/.ev/settings.json`.

The server binds this listener once, when it starts. If Tailscale was not
running then, or the machine has no Tailscale user as its owner, there is
no listener until you restart the server (`ev restart`).

This listener needs no token. The server asks the local Tailscale daemon
who each caller is, remembers the answer for an address for 60 seconds,
and admits the caller only when its Tailscale user is the user that owns
the server's machine. Devices of other users on the same tailnet are
refused with `caller is not a device of this server's owner`. If the
server also has a `--listen` token, a caller that sends that token is
admitted here too.

Your local server finds the others: it probes the same ten ports on every
online machine of the tailnet, except iOS and Android devices, and keeps
the ones that answer with the same API version.

```sh
ev machines                    # name, system, build, and address
ev --remote studio "run the benchmarks"
```

`--remote` takes the name in the first column, which is the first label of
the machine's DNS name. A machine with an empty address column runs no
reachable ev server of the same API version: check that Tailscale and ev
run there, under the same Tailscale user.

### SSH workers

A machine that you can reach only over SSH can also appear in
`ev machines`. List it under `ssh_workers` in `~/.ev/settings.json`:

```json
{
  "ssh_workers": [
    {"name": "lab", "host": "lab-box", "socket": "/home/me/.local/state/ev/ev.sock"}
  ]
}
```

| Field | Meaning |
| --- | --- |
| `name` | 1 to 64 lowercase letters, digits, `_`, or `-`, starting with a letter or digit, and not `local`; shown as `ssh:NAME`. |
| `host` | An alias from your SSH configuration, or `user@host`. |
| `socket` | Absolute path of the ev server's socket on that machine: `ev.sock` in its state directory. |
| `config` | Optional absolute path of an SSH configuration file. |

Before you add a worker:

- An ev server of the same API version runs on that machine. A command
  that needs the server, such as `ev sessions`, starts one.
- `ssh HOST` logs in without a prompt. The connection runs in batch mode,
  so use a key from your agent or an `IdentityFile`.
- The host key is in your `known_hosts`. ev refuses unknown and changed
  host keys; run `ssh HOST` once to record it.

Your server reads the setting again every second, so you do not restart
it. It keeps an SSH connection that forwards a private local socket to the
remote socket, and reconnects when it drops. At most 32 workers are
allowed. The desktop viewer can check a host and start or install ev on it
for you.

```sh
ev machines                    # ssh:lab appears with a socket path
ev --remote ssh:lab "run the tests"
```

Use the full `ssh:NAME` with `--remote`. A worker with an empty address
column is not connected: either SSH cannot log in, or no compatible ev
server answers on `socket`.

**An SSH worker reaches the remote server through its Unix socket, so that
server treats your sessions as local callers, with no restrictions.**

## What a network caller cannot do

A server has up to three listeners, and each admits different callers:

| Listener | Who is admitted | Trust |
| --- | --- | --- |
| Unix socket `ev.sock` in the state directory, mode `0600` | Any process of the server's account, including an SSH worker connection and a microVM host | Local caller |
| `--listen ADDR` | Any caller that sends the token | Network caller |
| Tailscale address | Devices of the Tailscale user that owns the machine | Network caller |

A network caller can start sessions, and those sessions run commands as
the server's account in any directory that account can reach. The server
refuses only these requests from a network caller:

- `dir:` inputs, and `git:` inputs that name a local path or `file://` URL:
  `directory and local repository inputs are only for the server's own
  machine`.
- Pods in a pool that the server's settings do not list: `list NAME under
  compute in the server's settings to run pods there`.
- Environment variables for a new session; it gets the server's own.
- `ev compute --remote NAME` and `ev volumes pull --remote NAME` against
  that server, its list of machines, stopping it, and changes to its
  provider credentials, provider settings, and MCP servers. These answer
  `perform this operation on the executing machine`.

Requests that carry browser headers (`Origin` or `Sec-Fetch-Site`) are
refused on every network listener with `browser requests are refused`.

## Pods

A pod session keeps its journal, model calls, credentials, and approvals
on the server, and runs its tools in an instance of its own: a Kubernetes
pod, a Docker container, or a directory on a machine reached over SSH.

```mermaid
flowchart LR
    C["ev on your machine"] -->|"session API"| S["ev server: journal, model calls, approvals"]
    S -->|"kubectl exec, docker exec, or ssh"| W["ev worker in the pod"]
    W -->|"runs shell and file tools"| P["pod workspace"]
    V["session volume on the server"] -->|"copied in at start"| P
    P -->|"copied back after a turn and at close"| V
```

These tools run in the pod: `shell`, `experiment`, `read_file`,
`write_file`, `edit_file`, `glob_files`, and `grep_files`. Every other
tool runs on the server. See [Tools](tools.md).

```sh
ev --pod gpu "train the model"                      # name a pool
ev --on gpu=l4,arch=amd64 "train the model"         # choose a pool by labels
ev --pod gpu --image rust:1.90 "build the crate"    # choose the image
ev pod SESSION_ID                                   # open a shell in the pod
```

| Flag | Meaning |
| --- | --- |
| `--pod POOL` | Run the tools in the named pool. A caller on the server's own machine can also name a kubeconfig context that settings do not list. |
| `--on POOL` | Same as `--pod POOL`. |
| `--on KEY=VALUE[,KEY=VALUE]` | Use the first listed pool, by name, whose labels have every value. At most 32 labels. If that pool then fails, the session does not move to the next match. |
| `--image IMAGE` | The image to run, in place of the pool's. Only valid with `--pod` or `--on`. |

A pod session always works in a [volume](volumes.md). Without `--input`,
the CLI copies the current directory into it. In that case, if the
directory has `.devcontainer/devcontainer.json` or `.devcontainer.json`
with an `image` field, the CLI uses that image unless you pass `--image`.
It ignores an image that contains `${`, and a dev container that builds
from a Dockerfile.

The server drives each provider through a program on its own machine:
`kubectl`, `docker`, or `ssh`. It places a static Linux `ev`, the worker,
in the instance and talks to it over that program's exec channel. Nothing
is published on the network, and any image with `sh` and the usual core
utilities works. To use another program, set `EV_KUBECTL`, `EV_DOCKER`, or
`EV_SSH` in the server's environment.

| Provider | Instance | Isolation that ev sets |
| --- | --- | --- |
| `kubernetes` | Pod `ev-SESSION_ID` in namespace `ev`, which ev creates if it is missing | No service account token, no privilege escalation, `NET_RAW` dropped, default seccomp profile, CPU, memory, and disk limits |
| `docker` | Container `ev-SESSION_ID` on a Docker context | `no-new-privileges`, `NET_RAW` dropped, CPU and memory limits with no extra swap, no host directory mounted. `disk` is not enforced. |
| `ssh` | Directory `~/.cache/ev/pods/ev-SESSION_ID` on the machine | None |

**An `ssh` pool shares the remote account with everything else there:
nothing isolates the session from the account's other files and processes,
and CPU and memory limits are not enforced. A container or pod is not a
security boundary against a hostile image or cluster either; ev applies
the settings above and no more. It does not restrict the pod's network,
and the process runs as the image's default user, which is often root.**

ev does not copy the server's environment, provider credentials, or SSH
keys into a pod. The pod gets the pool's `env`, and the Git `user.name`
and `user.email` of the server's account, so that commits made in the pod
have an author.

### Life of a pod

The server copies the pod's workspace into the session's volume after each
turn that ran something in the pod, so the volume holds the work as of the
last turn. If the pod disappears, the next tool call starts a new one from
that copy, and work done since the copy is lost. With an `idle` time in
the pool's settings, the server deletes an idle pod after copying its
workspace, and the next tool call starts it again.

`ev close ID` copies the workspace back one last time and removes the pod.
If that copy fails, the pod is kept and closing again retries.
`ev close --discard-workspace ID` removes the pod without the final copy.

`ev pod ID` opens a login shell in the workspace with `kubectl exec`,
`docker exec`, or `ssh` on the machine where you run it. For a session on
a remote server, a Kubernetes pod needs the same context in your local
kubeconfig, and Docker and SSH pods are reachable only from the server's
machine.

## Compute pools

A pool is a named place where a server runs pods. Pools are entries under
`compute` in the server's `~/.ev/settings.json`:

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

| Field | Default | Meaning |
| --- | --- | --- |
| `provider` | `kubernetes` | `kubernetes`, `docker`, or `ssh`. |
| `context` | the pool's name | Kubeconfig context, Docker context, or SSH alias or `user@host`. |
| `namespace` | `ev` | Kubernetes only. |
| `image` | `buildpack-deps:stable` | Image the pod runs. |
| `cpu`, `memory`, `disk` | `2`, `4Gi`, `20Gi` | Limits, as Kubernetes quantities. |
| `mounts` | none | Absolute path in the pod to the name of an existing claim (Kubernetes) or volume (Docker). Not for `ssh`. |
| `env` | none | Environment variables of the pod. |
| `spec` | none | Kubernetes placement fields: `affinity`, `imagePullSecrets`, `nodeSelector`, `priorityClassName`, `runtimeClassName`, `schedulerName`, `tolerations`, `topologySpreadConstraints`. |
| `idle` | never | Idle time before the pod is deleted, such as `90s`, `30m`, or `2h`. |
| `labels` | none | What `--on KEY=VALUE` matches. ev adds `provider`, `pool`, and `os=linux`; you cannot set `provider`, `pool`, or keys that start with `ev.`. `arch` must be `amd64` or `arm64`. |
| `explicit` | `false` | When `true`, only a request that names the pool can use it. |

Unknown fields are refused. The server reads the settings for each
request, so a new pool needs no restart.

### Set up a pool

Each provider needs the [worker bundle](#worker-bundles) on the server and
the following on the server's machine. The account that runs the server
runs these programs, with its own configuration and credentials.

| Provider | Needs | Common failures |
| --- | --- | --- |
| `docker` | The `docker` program, and a Docker context of the pool's `context` name whose engine answers `docker version`. | `cannot reach docker context NAME: ...; contexts: ...` lists the contexts that exist. `pulling IMAGE failed: ...` gives Docker's last line. A pull may take up to 30 minutes. |
| `kubernetes` | The `kubectl` program, and a kubeconfig context of that name that may create, read, exec into, and delete pods in the namespace. ev creates the namespace only if it is missing, which needs that permission too. | `cannot reach context NAME: ...; contexts: ...`. `pod NAME cannot start: ErrImagePull: ...` for an image the cluster cannot pull. `pod NAME did not start in time` after 10 minutes. |
| `ssh` | A Linux machine with `setsid`, `nohup`, `tr`, `flock`, and `grep`; a login without a prompt; the host key in `known_hosts`; a login shell that prints nothing when it is not interactive. | `cannot log in to HOST over SSH: ...`. `cannot reach HOST over SSH: ...; ev never accepts an unknown or changed host key`. `HOST has no flock; ssh pods need setsid, nohup, tr, flock, and grep`. `the login shell on HOST prints "..." before every command`. |

For example, to add an `ssh` pool on the machine `lab-box`, add
`"lab": {"provider": "ssh", "context": "lab-box"}` under `compute`, run
`ev compute --refresh`, and start a session with `ev --pod lab "..."` once
the status is `ok`.

`ev compute` lists the pools and checks each one:

```sh
ev compute [--remote NAME] [--refresh] [--json]
```

The columns are `NAME`, `PROVIDER`, `CONTEXT`, `OPEN` (open sessions),
`LABELS`, and `STATUS`. A status of `ok` means a new pod could start there
now; anything else is the reason it could not. A listing is reused for 5
seconds unless you pass `--refresh`. `--json` prints every field in full.

## Worker bundles

Pods need the static worker. A plain `make install` does not include it,
and a pod session then fails with `pods need the static workers: run make
install INSTALL_WORKERS=1, or set EV_POD_WORKER for the server`.

| Command | Effect |
| --- | --- |
| `make workers` | Cross-compiles `ev` in Docker for `linux-amd64`, `linux-arm64`, `darwin-amd64`, and `darwin-arm64`, and prints the directory that holds them. |
| `make install INSTALL_WORKERS=1` | Runs that build, then installs the workers as a bundle in `ev-workers/` beside the installed `ev`. |
| `make install WORKER_ARTIFACTS=DIR` | Installs a bundle from a directory that `make workers` printed. |

Both worker builds need a running Docker. For development, set
`EV_POD_WORKER` in the server's environment to the path of one static
Linux `ev` to use in place of the bundle.

## Run a relay

A relay joins two ends that cannot reach each other, such as an ev server
and a client that both sit behind firewalls. Both ends dial out to the
relay, which pairs their connections and forwards bytes between them.

```sh
ev relay serve --listen 0.0.0.0:7460
```

`--listen` defaults to `0.0.0.0:7460`. The relay prints `ev relay: listening
on http://ADDR` and serves plain HTTP and WebSocket; put a TLS proxy in
front of it for `https`. It forwards opaque binary messages, holds no
session data, and logs no keys or addresses. It does not encrypt: the two
ends must protect what they send. It stops on SIGINT or SIGTERM.

A key is a name the server side chooses: 32 to 64 characters of `[a-z0-9]`.
Anyone who knows a key can register under it or connect to it. All
endpoints take a WebSocket upgrade.

| Endpoint | Effect |
| --- | --- |
| `/v1/serve/KEY` | A server registers. The socket stays open; for each incoming client the relay sends one binary message, `{"incoming":"ID"}`. A newer registration under the same key closes the older socket. |
| `/v1/connect/KEY` | A client asks for the server under KEY. With none registered the relay answers HTTP 404 and does not upgrade. Otherwise it waits up to 10 seconds for the accept, then closes the socket. |
| `/v1/accept/ID` | The server opens a data socket for that client. The relay forwards each binary message between the two sockets unchanged and in order, and closes both when either ends. An unknown or expired ID gets HTTP 404. |

A bad key gets HTTP 404, and a connect over a limit gets HTTP 429.

Limits:

- A message holds at most 65 KiB; a larger one, or a text message, closes
  the socket and its pair.
- The relay reads from one side only as fast as the other side accepts
  writes, so it queues at most one message per direction.
- It pings each socket every 25 seconds and drops one that has sent nothing
  for 75 seconds. Pings stay between the relay and one socket.
- Each key has at most 64 pending connects, and at most 256 pending and
  spliced connects together.

## Share your server with a link

When two machines cannot reach each other, the server and the other
machine can both dial a [relay](#run-a-relay). The server prints a link
that carries the relay's address and what the other machine needs to
trust the server.

```sh
ev relay serve                  # once, on a machine both can reach
ev share --relay http://relay.example:7460 [ID|PREFIX|last]
                                # prints: ev join evr1:...
ev share --stop                 # ends it
```

`ev share` starts the local server if needed, registers it with the relay,
and prints `ev join LINK` on stdout. The server keeps sharing across
restarts until `ev share --stop`; the relay and secret live in
`share.json` in the state directory, mode `0600`. Run `ev share` again to
print a link for another session: it reuses the same secret, and `--relay`
is needed only the first time or to move to another relay. With no ID,
the link names this directory's last session, if it has one. The session
only says where the joiner lands.

**A link grants the whole server.** It grants what the `--listen` token
grants: sessions that run commands as your account, in any directory it can
reach, with the limits in [What a network caller cannot
do](#what-a-network-caller-cannot-do). Share it only with people you trust,
and treat it as a password. `ev share --stop` closes the open tunnels and
deletes the secret, so every link made before stops working; a new
`ev share` makes a new secret.

Inside the tunnel, the other machine speaks TLS to the server and checks
the server's certificate against the fingerprint in the link, then
authenticates with a token derived from the link's secret. The relay sees
the addresses on both sides, when they connect, and how much they send.
It cannot read or change the content, and it never receives the secret.
A relay on plain `http` is still safe in this respect, but anyone on the
path sees the same metadata.

### Join with a link

```sh
ev join evr1:... --user Bob     # a terminal in the link's session
ev sessions --remote evr1:...   # any command takes the link as its remote
```

The other machine needs only `ev`. `ev join` attaches to the link's
session; a link with no session starts one where the server runs. It needs
a terminal and takes the session flags, as `--user`. It stores nothing and
starts no local server. A link that cannot work fails at once:

| Message | Meaning |
| --- | --- |
| `this link's server is not sharing right now (ask for a new link)` | The server stopped sharing or is down. |
| `cannot reach the relay at URL: REASON` | The relay is down or blocked. |
| `this link does not match the server it reached` | The certificate is not the link's. |
| `not a link: REASON` | The text is damaged or is not an `evr1:` link. |

## Related

- [Sessions](sessions.md): session flags, closing, and deleting.
- [Volumes](volumes.md): the directories that pod sessions work in.
- [Subagents](subagents.md): child sessions, including on other machines.
- [HTTP API](http-api.md): how clients reach and authenticate to a server.
- [compute.rs](../crates/ev-remote/src/compute.rs): the provider interface.
- [lib.rs](../crates/ev-relay/src/lib.rs): the relay.
- [pods.rs](../crates/ev-session/src/pods.rs): pod sessions.
- [pools.rs](../crates/ev-session/src/pods/pools.rs): pool settings.
- [discovery.rs](../crates/ev-remote/src/discovery.rs): tailnet discovery.
