# Pod clusters

Each Kubernetes or Docker context that runs [pods](pods.md) can have
settings: its provider, the namespace, image, and limits of its pods, where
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

Requests over the local socket may name any context of the server's
kubeconfig. Requests over a network listener may only name contexts listed
under `pods`, and cannot use `dir:` inputs; an empty entry, such as
`"kind-ev": {}`, allows a context. Network callers can send a checkout as a
volume with `PUT /v1/volumes/HANDLE`; see [volumes](volumes.md).
