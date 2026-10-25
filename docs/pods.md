# Pods

A pod session runs its tools in its own Kubernetes pod. The server keeps
everything else: the journal, model calls, provider credentials, and
approvals. The pod gets a copy of the session's [volume](volumes.md), runs
shell commands and file tools in it, and hands the files back when the
session closes.

Plugging in a cluster means having a kubeconfig context on the server. ev
needs no operator, no service, and no image of its own.

## Try it with kind

```sh
make install INSTALL_WORKERS=1        # once: static Linux workers; needs Docker
kind create cluster --name ev
cd ~/src/app
ev --pod kind-ev
```

`ev --pod kind-ev` copies the current directory into a new pod, prints each
step, and starts the session. It prints the session ID, the volume's path,
and the pod's name:

```text
ev: tools run in pod ev/ev-0123456789abcdef0123456789abcdef on kind-ev (buildpack-deps:stable)
```

Work as in any session. Leaving the terminal keeps the session and its pod
running; `ev resume ID` returns to it. When the work is done:

```sh
ev close ID
git fetch /path/to/volume/data HEAD   # the path ev printed; inspect FETCH_HEAD
```

Closing copies the pod's workspace back into the volume and deletes the pod.
The work lands in the volume, not in the directory you started from; fetch
or copy it from there. To watch the pod, run
`kubectl --context kind-ev --namespace ev get pods`.

## Choose inputs and images

```sh
ev --pod kind-ev --input api=app --input web=site
ev --pod kind-ev --input .=dir:../other-checkout
ev --pod kind-ev --image rust:1.90
ev ask --pod kind-ev "Run the test suite and fix the first failure"
```

`--pod CONTEXT` names a context from the server's kubeconfig, as
`kubectl config get-contexts` lists them. Without `--input`, ev copies the
current directory; `--input NAME=dir:PATH` copies another one. ev refuses to
copy your whole home directory, or its own state unless Git ignores it there.
In a Git checkout, the copy
keeps `.git` and untracked files but leaves out what Git ignores, such as
`target/` or `node_modules/`; build them again in the pod. Links that point
outside the directory are dropped in the pod.

`--image` takes any image with `bash`, `sh`, `uname`, `cat`, `chmod`, and
`mv`; with `sha256sum`, an unchanged worker is not placed again. The default,
`buildpack-deps:stable`, has Git, curl, and common build tools; its first
pull takes a while.

Creation checks the worker and the cluster before it copies anything, then
reports each step and fails at once when the image cannot be pulled. A pod no
node can take reports why while it waits. If creation fails or loses its
connection, rerun the same command with `--id SESSION_ID`.

## What runs where

| In the pod | On the server |
| --- | --- |
| `shell`, `experiment`, `read_file`, `write_file`, `edit_file`, `glob_files`, `grep_files` | Model calls and credentials |
| Background shells, which survive a server restart | The journal, approvals, plans, questions, code mode |
| The pod's own environment variables, the server account's Git name and email, and `OMP_NUM_THREADS` set to the CPU limit, so `nproc` honors it | Skill text, instructions, and the session volume |

Pod sessions have no `subagent` tool and no browser, desktop, or MCP tools,
because those run on the server and would escape the pod. A skill's text is
read on the server; scripts it ships are not in the pod.

Use a provider that runs ev's tools, such as Codex or Chat Completions. The
Claude provider runs the Claude CLI's own tools where the CLI runs, which is
the server, so a pod session refuses its turns.

The server places a static `ev` worker in the pod through `kubectl exec` and
talks to it over the same channel. Restarting the server, or losing the
connection, does not stop the worker or its shells; the next tool call
reconnects. The server trusts what the pod reports only about files in the
workspace. When started as PID 1, `ev worker serve` keeps a dedicated
reaper as PID 1 and starts the tool worker as its child. Detached commands
orphaned by their parents are adopted and reaped by PID 1; shell exit
statuses remain owned by the tool worker. If the tool worker dies outside a
close, PID 1 exits too, and the session reports its pod gone.

## Close and outputs

Closing stops the session, ends every process in the pod but PID 1 and the
packing process (including the tool worker after it stops its shells),
copies the workspace back into the session's volume, and deletes the pod.
Only then is the archive complete; closing again changes nothing. If the
copy fails, the volume is unchanged, the pod is kept, and `ev close` again
retries. Until the copy is done, the volume is not an output: it cannot be
exported, pulled, used as an input, or forked. As on the way in, the copy
leaves out what Git ignores, so build output stays in the pod. Links that
point outside the workspace are dropped from the copy, and it may be no
larger than the pod's workspace limit.

`ev close` prints the volume's path and, for a copied checkout, the
`git fetch` command that takes the session's commits into it.

`ev close --discard-workspace ID` skips the copy and deletes the pod if the
cluster can be reached. Use it when the pod was replaced or the cluster is
gone; the volume keeps its last copy. `--keep-workspace` does not apply to
pod sessions.

While the session runs, its files live in the pod. The viewer shows the
volume as it was when the session started, and saving files through the
server is refused. Change files through the session.

## Lose a pod

A pod can be evicted or deleted. ev records the pod's UID when the session
becomes ready and never replaces a pod silently: the next tool call reports
that the pod is gone or was replaced. Work done in the pod since the session
started is lost. Closing keeps the volume's last copy, which holds the
inputs.

Deleting a session deletes its volume and, when the cluster can be reached,
its pod. Otherwise remove the pod yourself:
`kubectl --context CONTEXT --namespace ev delete pod -l ev.session=ID`.

## Configure clusters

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
session records its namespace, image, and limits when it starts. Going over
the workspace limit evicts the pod.

### Share caches between pods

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

Sessions record their mounts and variables when they start. Pods that share
a claim share its files, and concurrent builds wait for each other's locks.
A `ReadWriteOnce` claim mounts on one node at a time; to share one across
the nodes of a larger cluster, use storage that offers `ReadWriteMany`. A
claim that does not exist leaves the pod pending, and creation reports why.

Requests over the local socket may name any context of the server's
kubeconfig. Requests over a network listener may only name contexts listed
under `pods`, and cannot use `dir:` inputs; an empty entry, such as
`"kind-ev": {}`, allows a context.

## Requirements and limits

- The server needs `kubectl` on its `PATH` (or `EV_KUBECTL`) and a kubeconfig
  with access to pods and `pods/exec` in the namespace. Creating a missing
  namespace also needs permission to create namespaces.
- Pods need the static workers: `make install INSTALL_WORKERS=1` builds them
  for Linux and macOS with Docker. For development, set
  `EV_POD_WORKER=/path/to/static/ev` in the environment of `ev serve`; it is
  read when the server starts. The `pods` capability in `/v1/info` marks
  support.
- Nodes must be Linux on amd64 or arm64.
- The pod has no service account token, no service environment variables,
  dropped `NET_RAW`, no privilege escalation, and the runtime's default
  seccomp profile. It can still reach the network, including cloud metadata
  endpoints. Use pods on clusters you trust; they are not a sandbox for
  hostile code.
