# Pod clusters

Each Kubernetes or Docker context, or SSH host, that runs [pods](pods.md)
can have settings: its provider, the namespace, image, and limits of its pods, where
they run, the caches they share, when idle pods are freed, and whether
network callers may use the context.

## Set defaults

Optional defaults per context go in the server's `$EV_HOME/settings.json`:

```json
{
  "pods": {
    "kind-ev": {
      "namespace": "ev",
      "image": "buildpack-deps:stable",
      "cpu": "2",
      "memory": "4Gi",
      "disk": "20Gi"
    }
  }
}
```

These are the defaults. The namespace is created when it is missing. A
session records its namespace, image, limits, mounts, variables, and
placement when it starts. Going over the disk limit evicts the pod; the next
tool call starts a new one from the last turn's copy.

## Name pools

A `compute` entry is a pool: a name for a place to run pods. It takes the
same fields as a `pods` entry, and `context`, `labels`, and `explicit`. The
context defaults to the pool's name, and several pools may share one, each
with its own settings. A `pods` entry is the pool of the context of its
name; one name cannot be in both sections. `ev --pod NAME` names a pool.

```json
"compute": {
  "gpu": {"context": "kind-ev", "idle": "5m", "labels": {"arch": "amd64"}}
}
```

Pool names have no whitespace, `=`, or `,`. Label keys and values are 1
to 63 bytes of `a-z`, `0-9`, `.`, `_`, `/`, and `-`, and start and end
with a letter or digit. `provider`, `pool`, and keys starting with `ev.`
are ev's own; `os` can only be `linux`, and `arch` `amd64` or `arm64`.
ev checks names and labels when it places a pod. A session records the
pool of a `compute` entry and uses its settings, such as `idle`, while it
runs.

## Choose a pool by labels

`--on NAME` names a pool, as `--pod NAME` does. `--on KEY=VALUE`, with
pairs joined by `,`, asks the server to choose: of the pools under
`compute` and `pods`, sorted by the bytes of their names (so uppercase
first), it takes the first whose labels have every value asked for.
Besides its own labels, each pool has `provider` (`kubernetes`, `docker`,
or `ssh`), `pool` (its name), and `os` (`linux`); `arch` matches only
where a pool sets it. A `pods` entry has no other
labels. A pool with `"explicit": true` is never chosen; name it instead.

```sh
ev --on gpu=l4
ev --on provider=docker,arch=arm64
```

When the chosen pool fails, as when its cluster cannot be reached, the
session does not move to the next match; the error names the pool. When no
pool matches, the error lists each pool and why: it is explicit, a key is
not set or has another value, or its settings are invalid. `os` can only
ask for `linux`, and `arch` for `amd64` or `arm64`. The server chooses only
among listed pools, so network callers can use `--on` too. A retry with
`--id` resumes the session without choosing again. Servers without the
`compute` capability cannot choose; ev says so before it sends anything.

## List pools

`ev compute` lists the pools, sorted by name, with each pool's provider,
context, open sessions, labels, and status, in 100 columns; `--json` gives
every field whole. The status is `ok` when a new pod could start there
now, or why not: an invalid entry, a missing worker, or a context the
server cannot reach. ev checks four pools at a time and answers within 12
seconds; a pool not checked by then says so. A listing serves for 5
seconds; `--refresh` checks again.
Only the server's own machine can list them; a network caller, such as
one with a remote's URL and token, is refused.

## Run pods in Docker

`"provider": "docker"` runs a context's pods as containers on the Docker
context of that name, as `docker context ls` lists them, through the
`docker` CLI (or `EV_DOCKER`). Kubernetes is the default provider. One name
under `pods` serves one provider, so a Kubernetes and a Docker context
cannot share a name there.

```json
"colima": {
  "provider": "docker",
  "cpu": "4",
  "memory": "8Gi",
  "mounts": {"/cache": "cargo"},
  "env": {"CARGO_HOME": "/cache/home"}
}
```

```sh
ev --pod colima
docker --context colima ps --filter label=ev.managed-by=ev
```

Containers get the image, CPU, and memory limits, variables, and the same
hardening as pods: dropped `NET_RAW`, no privilege escalation, and no swap
beyond the memory limit. The image's entrypoint does not run. Docker cannot
bound a container's disk, so `disk` only bounds the copy back. `mounts`
names Docker volumes, which Docker creates when they are missing. Docker
pods take no `namespace` or `spec`. Variables reach Docker in a private
file, not on its command line. A container that stops, as when the engine
restarts, starts again with its files on the session's next tool call; a
removed one is replaced from the last turn's copy, as a lost pod is.

A container on Docker Desktop or Colima reaches the network through the
host, including services listening on it and the host's tailnet address,
which Tailscale admission takes for the server owner's device. Use Docker
pods for work you would run on the host yourself. `ev pod` opens a shell in
a container only on the server's own machine.

## Run pods on a machine over SSH

`"provider": "ssh"` runs a context's pods on the Linux machine that the
context's name reaches as an SSH alias or `user@host`, through the server's
`ssh` (or `EV_SSH`) and its `~/.ssh/config`. ev runs ssh in batch mode,
never accepts an unknown or changed host key, and forwards nothing; run
`ssh HOST` once to add the machine's key to `known_hosts`. The machine needs
`sh`, `setsid`, `nohup`, `tr`, `flock`, and `grep`, but no root and no
container runtime. The account's login shell must print nothing for
commands, as ev's streams share their output: print from `~/.bashrc` or
`~/.zshenv` only in an interactive shell.

```json
"build-box": {
  "provider": "ssh",
  "env": {"CARGO_TARGET_DIR": "/scratch/target"}
}
```

Each session gets a private directory, `~/.cache/ev/pods/ev-SESSION`, with
its workspace in `work/` and ev's worker beside it. To use another disk, link
`~/.cache/ev/pods` to a directory of the account's own, made for ev; ev
resolves the link, and the resolved path must be at most 48 bytes of
letters, digits, `.`, `_`, `-`, and `/`, so the worker's socket path fits.
The worker runs detached under the account, after the account's login
profile, and marks its processes with `EV_POD_HOME`. If it dies, as after
the machine restarts, the next tool call starts it again on the same files
and first stops what is left of the session's processes. Closing stops
every process the session started, unless it dropped the mark, and removes
the directory; what a removal cannot delete stays in a hidden `.trash-`
directory beside it, which the next close of the session retries.

The account is shared: nothing isolates the session from the account's other
files and processes, and sessions on one account can read and replace each
other's files, including their variables and ev's worker. `cpu` and `memory`
are recorded but not enforced; ev sets no `OMP_NUM_THREADS` there. With
systemd-logind's `KillUserProcesses=yes`, the machine stops the worker when
each ssh connection ends; turn the option off or list the account in
`KillExcludeUsers=`.
`image`, `namespace`, `spec`, and `mounts` do not apply. Variables reach the
machine in a private file, not on a command line. Use SSH pods on machines
and accounts you would let the agent use directly. `ev pod` opens a login
shell in the workspace with your own `ssh`, only on the server's machine.

## Free idle pods

`"idle": "30m"` deletes a session's pod once the session has had no turn for
that long and no command still runs in it, so open sessions do not hold the
cluster. It is off by default; durations take `s`, `m`, or `h`. The timer
starts after a turn's checkpoint succeeds. A command still running when it
ends, such as a long build, starts the timer again. The pod's files are
copied once more before it goes, so the volume holds what commands did after
the turn; a failed copy keeps the pod. The session's next tool call starts a
new pod from the volume; since nothing was lost, its result has no note
about lost work. Meanwhile, `ev pod` says that the session has no pod.

## Place pods

`spec` sets fields of the pod spec that decide where and how the pod runs:
`affinity`, `imagePullSecrets`, `nodeSelector`, `priorityClassName`,
`runtimeClassName`, `schedulerName`, `tolerations`, and
`topologySpreadConstraints`. Other fields, such as the containers, volumes,
and security settings, stay ev's.

```json
"prod": {
  "spec": {
    "runtimeClassName": "gvisor",
    "nodeSelector": {"pool": "agents"},
    "imagePullSecrets": [{"name": "registry"}]
  }
}
```

A runtime class such as gVisor or Kata isolates the pod from its node, for
work you trust less than the cluster. A runtime class the cluster does not
have fails creation at once with the cluster's message.

## Share caches between pods

Each pod starts empty, so every session downloads and builds dependencies
again. To keep them, create a persistent volume claim once and mount it with
`mounts` (a path in the pod to a claim in the namespace). `env` sets
variables, such as where a tool keeps its cache:

```sh
kubectl --context kind-ev --namespace ev apply -f - <<'YAML'
apiVersion: v1
kind: PersistentVolumeClaim
metadata: {name: cargo}
spec:
  accessModes: [ReadWriteOnce]
  resources: {requests: {storage: 30Gi}}
YAML
```

```json
"kind-ev": {
  "image": "rust:1.90",
  "mounts": {"/cache": "cargo"},
  "env": {"CARGO_HOME": "/cache/home", "CARGO_TARGET_DIR": "/cache/target"}
}
```

Mount paths must be absolute and clean, and must not overlap `/ev`, ev's
state, or the workspace; claim names are lowercase DNS labels. Variable
names use letters, digits, and `_`. Cache files outside the workspace are
not copied into the session volume. Pods that share a claim share its files;
Cargo's locks keep concurrent builds apart. A `ReadWriteOnce` claim mounts
on one node at a time; to share one across the nodes of a larger cluster,
use storage that offers `ReadWriteMany`. A claim that does not exist fails
creation at once.

## Identity and environment

The server reads its global Git `user.name` and `user.email` when it starts
a pod. If both exist, it passes them as Git configuration in the pod's
environment, so commits work and `git config user.name` shows them. Context
variables override them. Other server environment variables are not passed
through. ev also sets `OMP_NUM_THREADS` from the pod's CPU limit, so `nproc`
uses that limit.

## Who may use a context

A requested name resolves to a pool first, so a pool hides a context of the
same name. Requests over the local socket may also name any other context
of the server's kubeconfig, with the defaults. Requests over a network
listener may only name pools listed under `compute` or `pods`, and cannot
use `dir:` inputs; an empty entry, such as `"kind-ev": {}`, allows a
context. Network callers can send a checkout as a volume with
`PUT /v1/volumes/HANDLE`; see [volumes](volumes.md).
