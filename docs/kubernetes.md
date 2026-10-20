# Kubernetes subagents on kind

Run native ev subagents in retained Kubernetes pods while keeping Codex inference
credentials on the parent host. This guide targets the implementation in this
checkout and a trusted local kind cluster, not a hostile multi-tenant sandbox.
Each child starts with an empty `/data/workspace`. ev does not upload the host
checkout, synchronize files, or merge artifacts back into it.

## Requirements and boundaries

Install Go (the version in `go.mod`), Docker, kind, and kubectl on the host. Start
the Docker daemon. Use an existing host Codex login with access to `gpt-6.1-sol`.
The commands below build a Linux arm64 worker for an arm64 kind node; for an amd64
node, change both `GOARCH` and Docker's `--platform` to match.

The host needs permission to create, inspect, and delete pods, Secrets, and
persistent volume claims (PVCs), and to port-forward to pods in `ev-sandbox`.
The cluster needs a default storage class that can provision ReadWriteOnce PVCs.
Each child requests 1 GiB of storage, 100m CPU, and 64 MiB of memory; its container
limits are 1 CPU and 512 MiB of memory. Allow enough capacity for ten children.

Workers run as UID/GID 1000, drop all Linux capabilities, disable privilege
escalation, use the runtime-default seccomp profile, and do not mount a Kubernetes
service-account token. These settings are not a guarantee against hostile code.
Outbound networking is unrestricted: no NetworkPolicy is installed. Cluster
administrators and code running in a worker can inspect that worker's data and
control token.

The image contains ev, bash, git, CA certificates, and curl. It does not contain
the host source tree, kubeconfig, Codex login, host API token, or build toolchains.
Install additional tools in a separately reviewed image if a task needs them.

## Build and load the worker

Run these commands from the repository root. They build and install the host CLI,
then cross-compile only the binary used in the worker image:

```sh
make install
mkdir -p bin
CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go build -o bin/ev-linux ./cmd/ev
docker build --platform linux/arm64 \
  -f deploy/kubernetes/Dockerfile -t ev-worker:local .
```

The Dockerfile copies only `bin/ev-linux`. The root `.dockerignore` excludes all
other files except the Docker build metadata; do not add credentials to the image
or widen the build context to include the host checkout.

Create the dedicated local cluster if it does not already exist:

```sh
kind create cluster --name kind
```

Load the image into that explicit cluster, create the dedicated namespace, and
check the context and storage:

```sh
kind load docker-image ev-worker:local --name kind
kubectl --context kind-kind create namespace ev-sandbox
kubectl --context kind-kind --namespace ev-sandbox get pods
kubectl --context kind-kind get storageclass
kubectl --context kind-kind get nodes -o wide
```

Skip namespace creation if `ev-sandbox` already exists. All ev Kubernetes commands
pin the configured context and namespace; they do not use kubectl's current
context implicitly. The local image uses `IfNotPresent`. After rebuilding the same
tag, reload it into kind; already running workers keep their original image.

## Configure an isolated parent

Keep the experimental daemon separate from your normal ev daemon. Before changing
`EV_HOME`, identify where your existing login lives. ev reads its own credential
file from `EV_HOME/codex-auth.json`, with the Codex CLI login under `CODEX_HOME` as a
fallback (`~/.codex` by default). Do not print or copy credential contents into
this guide, an image, a Kubernetes Secret, or the isolated config directory.

Point `CODEX_HOME` at an existing Codex CLI login directory. The following example
uses its default location; replace it if your login uses another directory. If
your only login is the old `EV_HOME/codex-auth.json`, establish a Codex CLI login on the
host first rather than copying that secret into this experiment.

In a host shell, run:

```sh
export CODEX_HOME="${CODEX_HOME:-$HOME/.codex}"
export EV_HOME="$HOME/.ev-kube-sandbox"
export EV_STATE="$HOME/.local/state/ev-kube-sandbox"
export EV_ROUTINES=off
mkdir -p "$EV_HOME" "$EV_STATE"
chmod 700 "$EV_HOME" "$EV_STATE"
```

For a new isolated config directory, create `$EV_HOME/settings.json`:

```json
{
  "provider": "codex",
  "model": "gpt-6.1-sol",
  "effort": "low",
  "kubernetes": {
    "context": "kind-kind",
    "namespace": "ev-sandbox",
    "image": "ev-worker:local",
    "model": "gpt-6.1-sol",
    "effort": "low"
  }
}
```

If the file already exists, merge these settings instead of overwriting it. The
Kubernetes model and effort are fixed by the parent for child inference. This
backend supports ev's native Codex loop, not a Claude runtime inside the pod.

Start the isolated daemon in the foreground on an unused loopback test port:

```sh
ev serve --tailscale=false --listen 127.0.0.1:7358
```

Keep this shell open. In a second shell, export the same `EV_HOME`, `EV_STATE`,
`CODEX_HOME`, and `EV_ROUTINES` values. Local CLI commands use the isolated state
directory's Unix socket; they do not need a remote entry for the test port.

## Delegate and inspect

The model-facing placement selector is exactly
`kubernetes/kind-kind/ev-sandbox`. Use it in the parent prompt, not a bare
`kubernetes` alias. For example, this command incurs real inference costs:

```sh
ev ask --provider codex --model gpt-6.1-sol --effort low \
  'Use the subagent tool to launch ten concurrent children on kubernetes/kind-kind/ev-sandbox. Give each child a distinct number. Each child must run hostname, write its number and hostname to a file in /data/workspace, and report its full child session ID, hostname, and file path. Wait for all children and summarize the ten results. Do not delete the workers.'
```

Check that the parent reports ten distinct child IDs and hostnames. Inspect the
retained resources from the host:

```sh
ev kube list
kubectl --context kind-kind --namespace ev-sandbox get pods,pvc
```

The native tool supports batches of ten children and limits active delegations
per parent session to ten. This is not a namespace-wide or global quota, and it
is not a spend limit. Multiple parents can launch additional workers.

Each child has a deterministic `ev-CHILD_ID` pod, Secret, and PVC. The PVC retains
its session state and workspace. To inspect a particular worker, replace
`CHILD_ID` below with its full 32-character lowercase hexadecimal session ID:

```sh
kubectl --context kind-kind --namespace ev-sandbox logs ev-CHILD_ID
kubectl --context kind-kind --namespace ev-sandbox exec ev-CHILD_ID -- \
  ls -la /data/workspace
```

To stop a child without deleting its files, ask its parent to call `subagent`
with `action: "stop"` and the full child session ID. Closing the parent session
also requests a stop for its children. A stop never provisions a missing worker.
`ev resume CHILD_ID` does not attach directly to pod workers; use the parent for
control and kubectl for file and log inspection.

The parent reaches the worker through a loopback-only kubectl port-forward and a
per-child control token. The native agent loop and tools run in the pod. Inference
requests travel back through that authenticated connection; the host calls Codex
and returns whole responses, not token deltas. Attachments are not supported by
this relay. File artifacts remain in the PVC, not in the parent's checkout.

## Restarts and retention

Stopping observation, closing a tunnel, or stopping the parent daemon does not
delete workers. With the same configuration and `EV_STATE`, restarting the parent
and reloading the parent session can resume observation. A live worker can wait at
its next inference request until the host relay reconnects. A lost bridge can
cause inference to repeat, with additional cost; do not assume exactly-once model
calls. Parent recovery pauses automatic result delivery; accepted user input in
the recovered parent resumes it.

After ev commits a task launch, recovery requires the retained PVC. If that
storage is missing, the delegation fails instead of rerunning its task in a fresh
workspace. If the pod is missing but its verified PVC remains, ev can recreate
the pod and control-token Secret from the current matching configuration.

A worker restart is different. Its PVC retains history and files, but it cannot
resume arbitrary running tools. Recovery marks the unfinished turn interrupted;
it does not silently replay those tools. Pods use `restartPolicy: Never`, not a
controller that continuously replaces them. Retained storage is not a live-process
checkpoint.

Keep `$EV_STATE/kubernetes-key` stable and private. ev derives resource ownership
and per-child control tokens from this key. A new state directory creates a new
identity that cannot list or delete the original identity's workers through
`ev kube`. Preserve the original state and key until cleanup is complete. Keep the
configured context and namespace stable when reopening a delegated session;
changed settings reject the old placement selector instead of redirecting it.

## Explicit cleanup

List resources using the same isolated environment and configuration:

```sh
ev kube list
```

**Deletion permanently removes the child's workspace and recovery history.** Stop
or finish the child first. Replace `CHILD_ID` with the full child ID, without the
`ev-` resource-name prefix:

```sh
ev kube delete CHILD_ID
```

This command checks ownership and deletes that child's pod, Secret, and PVC. It is
not just an interrupt command. There is no automatic TTL cleanup. Confirm removal
with `ev kube list`, then repeat for each child you intend to discard. Do not
delete the namespace or cluster as a substitute for scoped cleanup if they contain
other resources.

After cleanup, `ev stop` in the isolated environment stops only that local daemon.
Keep the isolated state if you still need parent session history or retained
worker ownership.

## Troubleshooting

- **Daemon cannot bind its Unix socket:** keep `EV_STATE` short, as in the example
  above. A deep workspace path can exceed the operating system's socket-path limit
  and fail with `bind: invalid argument` on macOS.
- **Worker does not start:** inspect `kubectl --context kind-kind --namespace ev-sandbox describe pod ev-CHILD_ID`. Image pull errors require the correct
  image tag loaded into the named kind cluster. Pending volumes require a working
  default storage class; scheduling failures require enough node capacity.
- **Worker waits for inference:** confirm that the parent daemon is running with
  the original state and that its host Codex login is available through
  `CODEX_HOME`. Do not solve host authentication failures by mounting credentials
  into the worker.
- **Ownership or identity mismatch:** restore the original state key and matching
  configuration. ev refuses to adopt a conflicting resource; do not remove labels
  or bypass that check to force attachment.
- **Files seem missing:** inspect `/data/workspace` inside the child. The host
  checkout is not synchronized, and deleting the PVC destroys retained files.
