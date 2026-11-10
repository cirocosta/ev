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

| Command | Effect |
| --- | --- |
| `ev remote add NAME --url URL --token-stdin [--default]` | Saves or replaces a profile. The first profile becomes the default. |
| `ev remote list` | Prints each profile's name and URL; `*` marks the default. |
| `ev remote remove NAME` | Deletes a profile. |

The URL must be an `http` or `https` origin without credentials, a path, a
query, or a fragment. A name cannot be `local`, contain whitespace, or
start with `vm:`. Profiles are stored with their tokens in `remotes.json`
in your local state directory, with mode `0600`.

`--remote` resolves its value in this order:

| Value | Server |
| --- | --- |
| `vm:DIR` | The guest of the microVM whose state directory is `DIR` |
| empty or `local` | Your local server |
| `default` | The default profile |
| a profile name | That profile |
| any other name | The machine of that name from `ev machines` |

## Machines on your tailnet

[Tailscale](https://tailscale.com) is a private network (a tailnet)
between your devices. When Tailscale runs on a machine, the ev server
there also listens on the machine's Tailscale address, on the first free
port from 7448 to 7457. This is on by default. Turn it off with
`ev serve --tailscale=false` or `"tailscale": false` in
`~/.ev/settings.json`.

This listener needs no token. For each new caller address, the server asks
the local Tailscale daemon who the caller is, and admits it only when the
caller's Tailscale user is the user that owns the server's machine. Devices
of other users on the same tailnet are refused with `caller is not a device
of this server's owner`.

Your local server finds the others: it probes the same ten ports on every
online machine of the tailnet, except iOS and Android devices, and keeps
the ones that answer with the same API version.

```sh
ev machines                    # name, system, build, and address
ev --remote studio "run the benchmarks"
```

`--remote` accepts a machine's short name or its full DNS name.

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
| `name` | 1 to 64 lowercase letters, digits, `_`, or `-`; shown as `ssh:NAME`. |
| `host` | An alias from your SSH configuration, or `user@host`. |
| `socket` | Absolute path of the ev server's socket on that machine. |
| `config` | Optional absolute path of an SSH configuration file. |

Your server keeps an SSH connection that forwards a private local socket
to that socket, and reconnects when it drops. At most 32 workers are
allowed. The connection runs in batch mode and refuses unknown host keys,
so the host must already be in your `known_hosts`. The desktop viewer can
check a host and start or install ev on it for you.

**An SSH worker reaches the remote server through its Unix socket, so that
server treats your sessions as local callers, with no restrictions.**

## What a network caller cannot do

A server trusts callers on its Unix socket. Callers that arrive with a
token or over Tailscale are network callers, and the server refuses these
requests from them:

- `dir:` inputs, and `git:` inputs that name a local path or `file://` URL.
- Pods in a pool that the server's settings do not list.
- Environment variables for a new session; it gets the server's own.
- `ev compute --remote NAME` and `ev volumes pull --remote NAME` against
  that server, and changes to its provider credentials. These answer
  `perform this operation on the executing machine`.

Requests that carry browser headers (`Origin` or `Sec-Fetch-Site`) are
refused on every network listener.

## Pods

A pod session keeps its journal, model calls, credentials, and approvals
on the server, and runs its tools in an instance of its own: a Kubernetes
pod, a Docker container, or a directory on a machine reached over SSH.

```mermaid
flowchart LR
    S["ev server: journal, model, approvals"] -->|"tool calls"| W["ev worker in the pod"]
    V["session volume"] -->|"copied in at start"| P["pod workspace"]
    P -->|"copied back after each turn and at close"| V
    W --- P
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
| `--on KEY=VALUE[,KEY=VALUE]` | Use the first listed pool, by name, whose labels have every value. At most 32 labels. |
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
is published on the network, and any image with a shell works.

| Provider | Instance | Isolation that ev sets |
| --- | --- | --- |
| `kubernetes` | Pod `ev-SESSION_ID` in namespace `ev`, which ev creates if it is missing | No service account token, no privilege escalation, `NET_RAW` dropped, default seccomp profile, CPU, memory, and disk limits |
| `docker` | Container `ev-SESSION_ID` on a Docker context | `no-new-privileges`, `NET_RAW` dropped, CPU and memory limits, no host directory mounted |
| `ssh` | Directory `~/.cache/ev/pods/ev-SESSION_ID` on the machine | None |

**An `ssh` pool shares the remote account with everything else there:
nothing isolates the session from the account's other files and processes,
and CPU and memory limits are not enforced. A container or pod is not a
security boundary against a hostile image or cluster either; ev applies
the settings above and no more.**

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
| `mounts` | none | Path in the pod to an existing claim (Kubernetes) or volume (Docker). |
| `env` | none | Environment variables of the pod. |
| `spec` | none | Kubernetes placement fields: `affinity`, `imagePullSecrets`, `nodeSelector`, `priorityClassName`, `runtimeClassName`, `schedulerName`, `tolerations`, `topologySpreadConstraints`. |
| `idle` | never | Idle time before the pod is deleted, such as `90s`, `30m`, or `2h`. |
| `labels` | none | What `--on KEY=VALUE` matches. ev adds `provider`, `pool`, and `os=linux`. |
| `explicit` | `false` | When `true`, only a request that names the pool can use it. |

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

## Related

- [Sessions](sessions.md): session flags, closing, and deleting.
- [Volumes](volumes.md): the directories that pod sessions work in.
- [Subagents](subagents.md): child sessions, including on other machines.
- [HTTP API](http-api.md): how clients reach and authenticate to a server.
- [compute.rs](../crates/ev-remote/src/compute.rs): the provider interface.
- [pods.rs](../crates/ev-session/src/pods.rs): pod sessions.
- [pools.rs](../crates/ev-session/src/pods/pools.rs): pool settings.
- [discovery.rs](../crates/ev-remote/src/discovery.rs): tailnet discovery.
