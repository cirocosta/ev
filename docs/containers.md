# Containers

A container session runs its tools in its own Docker container, the way a
[pod session](pods.md) runs them in a Kubernetes pod. The server keeps the
journal, model calls, provider credentials, and approvals. The container
gets a copy of the session's [volume](volumes.md) and runs shell commands
and file tools in it. The server copies the files back after each turn and
when the session closes.

Plugging in Docker means having a Docker context on the server. ev needs no
image of its own and publishes nothing.

## Try it

```sh
make install INSTALL_WORKERS=1        # once: static Linux workers; needs Docker
cd ~/src/app
ev --docker default
```

`ev --docker default` copies the current directory into a new container,
prints each step, and starts the session:

```text
ev: tools run in container ev-0123456789abcdef0123456789abcdef on default (buildpack-deps:stable)
```

Work as in any session; leaving the terminal keeps the session and its
container running, and `ev resume ID` returns to it. After each turn the
volume holds the container's files, so the session's commits can be fetched
while it runs. `ev close ID` copies the workspace back a last time and
removes the container. The work lands in the volume, not in the directory
you started from; `ev close` prints the `git fetch` that takes its commits.

`--docker CONTEXT` names a context of the server's Docker CLI, as
`docker context ls` lists them. `default` is whatever `DOCKER_HOST` means
for `ev serve`; Docker Desktop's context is `desktop-linux`, so use
`ev --docker "$(docker context show)"` there. Inputs, `--image`, dev
container images, `--remote`, `--id` retries, and `ev ask --docker` work as
for pods; see [choose inputs and images](pods.md#choose-inputs-and-images).
`--pod` and `--docker` exclude each other.

Creation reaches the daemon and pulls the image before it records or copies
anything, so a mistyped image or context leaves no session behind. To watch
containers, run `docker ps --filter label=ev.session`.

## Same as pods

These work exactly as for pods:

- [What runs where](pods.md#what-runs-where): core tools in the container;
  no `subagent`, browser, desktop, or MCP tools; Claude cannot drive a
  container session, since its own tools run on the server.
- [Checkpoints and close](pods.md#checkpoints-and-close): the workspace
  comes back after each turn without stopping anything; close stops
  everything in the container and copies it back a last time;
  `--discard-workspace` skips that copy; until it is done, the volume is not
  an output.
- While the session runs, its files live in the container; saving files
  through the server and forking are refused.

## Restarts and lost containers

Docker restarts a session's container after the daemon restarts or the host
reboots. Its files survive in the container's volume; its processes and
background shells do not. The next tool call places a fresh worker and goes
on.

A container stopped by hand or exited still has its files: the next tool
call or `ev close ID` starts it again. After a tool call starts it, the
call's result begins with a note that running commands were lost. A paused
container is unpaused, and its commands go on. While stopped, a container is
not safe from `docker container prune`.

ev records the container's ID when the session becomes ready. When that
container is gone, as after a prune, the next tool call removes whatever is
left of the session's containers, starts a new one from the volume's last
copy, and records its ID; its result begins with a note that work since the
last copy was lost. Closing a session whose container is gone keeps the
volume's last copy.

Deleting a session removes its container when Docker answers. Otherwise
remove it yourself:

```sh
docker --context CONTEXT rm -f -v $(docker --context CONTEXT ps -aq --filter label=ev.session=ID)
docker --context CONTEXT volume rm $(docker --context CONTEXT volume ls -q --filter label=ev.session=ID)
```

## Configure contexts

Optional defaults per context go in the server's `$EV_HOME/settings.json`:

```json
{
  "containers": {
    "default": {
      "image": "buildpack-deps:stable",
      "memory": "8g",
      "idle": "30m"
    }
  }
}
```

`memory` takes Docker's sizes, such as `512m` or `8g`, of at least 6 MiB;
the default is `4g`, with no swap beyond it. `idle` removes a session's container once the
session has had no turn for that long and no command still runs in it, as
for [pods](pod-clusters.md#free-idle-pods); it is off by default. A session
records its image and memory when it starts.

Requests over the local socket may name any context. Requests over a network
listener may only name contexts listed under `containers`, and cannot use
`dir:` inputs; an empty entry, such as `"default": {}`, allows a context.

## A container shares the server's machine

A pod usually runs on a cluster node. A container on the `default` context
runs beside the server, which changes what it can affect:

- Docker access is root on the daemon's host. Only give ev a context you
  would give the server account.
- The container's workspace lives in Docker's storage, usually on the same
  disk as ev's state. There is no disk limit; a container that fills the
  disk can stop every session from writing its journal. Copying back is
  capped at 64 GiB; if a close fails for size, copy what you need out with
  `docker cp`, then close with `--discard-workspace`, which keeps the last
  turn's copy.
- The container reaches the network through Docker's bridge, including
  services on the host that listen on all addresses.
- Pulls use the server account's registry credentials, for any image a
  session names.

The container runs with `NET_RAW` dropped, `no-new-privileges`, Docker's
default seccomp profile, a memory limit without extra swap, and at most 4096
processes. It is not a sandbox for hostile code.

## Requirements and limits

- The server needs `docker` on its `PATH` (or `EV_DOCKER`) and access to the
  context's daemon, which must run Linux containers on amd64 or arm64.
- Containers need the static workers, as pods do; see
  [pods' requirements](pods.md#requirements-and-limits). The `containers`
  capability in `/v1/info` marks support.
- ev sets no CPU limit: rootless Docker often lacks the CPU controller.
- Podman's Docker shim has no contexts and is unsupported.
- `ev pod ID` opens shells in pods only; for a container session it prints
  the `docker --context CONTEXT exec -it ev-ID sh` to run instead.
- Close container sessions before downgrading the server: an older server
  would treat a container session's journal as a plain volume session and
  run its tools on the host.
