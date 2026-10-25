# Pods

A pod session runs its tools in its own Kubernetes pod, in a Docker
container, or in a directory on a Linux machine over SSH, when a context's
settings choose Docker or SSH. The server keeps
everything else: the journal, model calls, provider credentials, and
approvals. The pod gets a copy of the session's [volume](volumes.md) and
runs shell commands and file tools in it. The server copies the files back
after each turn and when the session closes.

Plugging in a cluster means having a kubeconfig context on the server. ev
needs no operator, no service, and no image of its own. To run pods on a
Docker engine instead, such as Colima or Docker Desktop, see
[Pod clusters](pod-clusters.md#run-pods-in-docker); for a machine over SSH,
see [Pod clusters](pod-clusters.md#run-pods-on-a-machine-over-ssh).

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

Work as in any session. Leaving the terminal keeps the session running;
`ev resume ID` returns to it. `ev pod ID` opens a shell in the pod's
workspace with your local `kubectl`, to look at what the agent does; for a
session on another server, your kubeconfig needs that context.

After each turn the volume holds the pod's files, so the session's commits
can be fetched while it runs. When the work is done, close the session and
run the `git fetch` it prints:

```text
$ ev close ID
ev: the session's files are in volume HANDLE at PATH
ev: to take its commits: git -C ~/src/app fetch PATH HEAD
```

Closing copies the workspace back a last time and deletes the pod. The work
lands in the volume, not in the directory you started from; merge or
cherry-pick `FETCH_HEAD`. To watch the pods, run
`kubectl --context kind-ev --namespace ev get pods`.

## Choose inputs and images

```sh
ev --pod kind-ev --input api=app --input web=site
ev --pod kind-ev --input .=dir:../other-checkout
ev --pod kind-ev --image rust:1.90
ev ask --pod kind-ev "Run the test suite and fix the first failure"
```

`--pod CONTEXT` names a context from the server's kubeconfig, as
`kubectl config get-contexts` lists them; an unknown context's error lists
the known ones. `--pod` and `--on` also name
[pools](pod-clusters.md#name-pools), and `--on KEY=VALUE` chooses one by its
labels. Without `--input`, ev copies the current directory;
`--input NAME=dir:PATH` copies another one. ev refuses to copy your whole
home directory, or its own state or configuration unless Git ignores them
there. In a Git checkout, the copy keeps `.git` and untracked files but
leaves out what Git ignores, such as `target/` or `node_modules/`; build them
again in the pod. Links that point outside the directory are dropped in the
pod.

With `--remote MACHINE`, the server cannot see your directory, so the client
sends it, without what Git ignores, as a volume of that server, and removes
that volume once the session holds its copy. A retry with `--id` reuses the
sent volume. A cluster attached to one server then serves every machine
that can reach it:

```sh
ev --remote big-box --pod prod-cluster
ev close --remote big-box ID     # prints: ev volumes pull big-box HANDLE
```

`--image` takes a Linux image with `sh`, `sleep`, `uname`, `cat`, `chmod`,
and `mv`; with `sha256sum`, an unchanged worker is not placed again. When ev
copies the current directory and `--image` is not given, it uses the `image`
of the checkout's dev container (`.devcontainer/devcontainer.json` or
`.devcontainer.json`), the image its developers already work in. A dev
container that builds from a Dockerfile, or whose image needs `${...}`
expansion, names none; ev then uses the context's image. The default,
`buildpack-deps:stable`, has Git, curl, and common build tools; its first
pull takes a while.

Creation checks the worker and the cluster before it copies anything, then
reports each step. It fails at once when the image cannot be pulled, a
mounted claim does not exist, or the cluster refuses the pod; a pod no node
can take reports why while it waits. Until it is ready, `ev sessions` lists
the session as `provisioning`. If creation fails or loses its connection,
rerun the same command with `--id SESSION_ID`.

## What runs where

| In the pod | On the server |
| --- | --- |
| `shell`, `experiment`, `read_file`, `write_file`, `edit_file`, `glob_files`, `grep_files` | Model calls and credentials |
| Background shells, which survive a server restart | The journal, approvals, plans, questions, code mode |
| The pod's own environment, plus Git identity and `OMP_NUM_THREADS` | Skill text, instructions, and the session volume |

The model's instructions say that its tools run in a pod, from which image,
with which limits, and when files go back to the server. Pod sessions have
no `subagent` tool and no browser, desktop, or MCP tools, because those run
on the server and would escape the pod. A skill's text is read on the
server; scripts it ships are not in the pod.

Use a provider that runs ev's tools, such as Codex or Chat Completions. The
Claude provider runs the Claude CLI's own tools where the CLI runs, which is
the server, so a pod session refuses its turns.

The server places a static `ev` worker in the pod through `kubectl exec` and
talks to it over the same channel. Restarting the server, or losing the
connection, does not stop the worker or its shells; the next tool call
reconnects. The server trusts what the pod reports only about files in the
workspace. PID 1 in the pod reaps orphaned commands and runs the tool worker
as its child; if the worker dies outside a close, PID 1 exits too. On
SIGTERM, as when the pod is deleted, PID 1 stops the worker and exits.

## Checkpoints and close

After each turn that used the pod, or left a command running, the server
copies the pod's workspace into the volume, without what Git ignores and
without stopping anything the session runs. The copy runs in the
background; one runs at a time, a turn that ends during it is copied
after it, and a failed copy is tried again after the next turn. The viewer and `git fetch` see the last
successful copy. A file that grows during the copy, such as a log, is copied
as far as it was when opened. Git objects are read after refs, so a commit
made during the copy never leaves a copied ref without its object. Saving
files through the server is refused; change files through the session.

Closing stops the session, ends every process in the pod but PID 1 and the
packing process, copies the workspace back into the volume, and deletes the
pod. Only then is the archive complete; closing again changes nothing. If
the copy fails, the volume is unchanged, the pod is kept, and `ev close`
again retries. Until the archive is complete, the volume cannot be
exported, pulled, used as an input, or forked. Links that point outside the
workspace are dropped from the copy, and it may be no larger than the pod's
disk limit.

`ev close --discard-workspace ID` skips the final copy and deletes the pod if
the cluster can be reached; it does not wait for a copy in flight. Use it to
drop the pod's work since the last turn, or when the cluster is gone; the
volume keeps its last copy. `--keep-workspace` does not apply to pod
sessions.

## Lose a pod

A pod can be evicted, deleted, or lost with its node. ev records the pod's
UID when the session becomes ready. When that pod is gone, has stopped, or
was replaced by one ev did not start, the next tool call removes whatever
holds the name, starts a new pod from the volume's last copy, and records
its UID. Its result begins with a note: work since the last copy and running
commands were lost. Closing never copies a replaced pod's files back; the
volume keeps its last copy. Closing or deleting the session stops a restart
that is still waiting for the new pod.

Deleting a session deletes its volume and, when the cluster can be reached,
its pod. Otherwise remove the pod yourself:
`kubectl --context CONTEXT --namespace ev delete pod -l ev.session=ID`.

## Configure clusters

Each context can set its pods' namespace, image, limits, placement (such as
node selectors or a gVisor runtime class), shared caches, environment, and
an idle time after which unused pods are freed. Network callers may only use
the pools listed. See [Pod clusters](pod-clusters.md).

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
  hostile code unless the context sets a sandboxing runtime class (see
  [Pod clusters](pod-clusters.md#place-pods)).
- Close pod sessions before downgrading the server: an older server reads
  only the first pod UID and takes a restarted pod for a replaced one. It
  also refuses Docker and SSH pod sessions and a `provider` in the `pods`
  settings.
