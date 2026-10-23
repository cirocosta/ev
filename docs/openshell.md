# OpenShell integration experiment

Run one ev server inside one OpenShell sandbox per trust domain. Keep ev clients
and OpenShell administration outside. This puts native file tools, shell jobs,
Git, MCP subprocesses, and browser processes inside the same enforcement boundary
without changing ev's event log or tool APIs.

**Status: experimental and blocked on process-group cancellation.** OpenShell
v0.1.5 denies the negative-PID signals ev uses to stop process groups. A real
`force=true` shell stop waited 119,949 ms for a 120-second job to finish normally.
The supplied launcher detects this incompatibility and exits before ev listens.
Do not use this release combination for unattended work.

This guide describes the tested design, its limits, and the evidence needed to
make it usable. It does not add an `ev --sandbox` flag or change local sessions.

## The boundary

```mermaid
flowchart LR
    subgraph outside ["Operator and client machines"]
        client["ev terminal or ev-view"]
        forward["OpenShell loopback forward"]
        admin["OpenShell CLI and gateway credentials"]
    end
    gateway["OpenShell gateway"]
    supervisor["Trusted OpenShell supervisor"]
    subgraph sandbox ["One sandbox: one trust domain"]
        gate["Process-group capability check"]
        server["ev serve on 127.0.0.1:7448"]
        tools["File tools, shell, Git, MCP, browser"]
        state["/sandbox: repository, config, event logs"]
        gate -->|"only if supported"| server
        server --> tools
        server --> state
        tools --> state
    end
    upstream["Approved API endpoints"]
    client -->|"Bearer-authenticated HTTP and NDJSON"| forward
    forward -->|"Authenticated gRPC tunnel"| gateway
    admin --> gateway
    gateway --> supervisor
    supervisor --> server
    tools -->|"Policy-mediated egress"| supervisor
    server -->|"Model requests"| supervisor
    supervisor --> upstream
```

The client uses ev's existing remote protocol. The gateway and supervisor route
the connection to the server's loopback listener. The host forward also binds to
loopback. Neither ev's port nor a public OpenShell service needs to be exposed.
For a second machine, use an authenticated tunnel to that forward, or operate an
authenticated OpenShell client there. HTTP bearer tokens must not cross an
untrusted network in plaintext.

All sessions in the sandbox share a UID, filesystem, provider authority, and ev
server. An agent can read the server token, modify writable session logs and
settings, and call ev's trusted local socket. The token authenticates outside
clients; it does not separate the agent from its server. Use separate sandboxes
for repositories or tasks that must not share authority. Event logs remain ev's
source of truth, but they are not tamper-proof audit records against the agent.

The gateway and its compute driver are trusted administrators. Keep their
credentials, the Docker socket, host homes, and host repository mounts outside
the workload. This recipe copies a binary into an image and uses sandbox-local
storage. File edits do not synchronize back to the host.

## Why contain the whole server

| Mechanism | Assessment |
|---|---|
| Wrap only the `shell` tool in `openshell sandbox exec` | Direct file tools, Git, MCP, browser operations, and server-side processing remain outside. Local paths and remote jobs also acquire different lifecycles. |
| Implement remote versions of every tool | Requires new filesystem, process, cancellation, and recovery contracts across the harness. It is a substantially larger design. |
| Run the server inside OpenShell | Covers existing native operations without changing their path identity or event ownership. The experiments support this design, subject to cancellation compatibility. |

The baseline is visible in [`internal/tool`](../internal/tool/tool.go),
[`internal/shell`](../internal/shell/shell.go), and
[`internal/cli/serve.go`](../internal/cli/serve.go). OpenShell supplies the outer
boundary. ev still owns sessions, tool results, approvals, background processes,
and replay. An ev approval cannot override an OpenShell denial. OpenShell's
policy decisions do not automatically become ev events: ev records the tool
failure; the operator inspects detailed denials with `openshell logs`.

## The cancellation blocker

OpenShell v0.1.5's
[`child_seccomp.rs`](https://github.com/NVIDIA/OpenShell/blob/bdb956f2cd65a635f1294fccf1d138d263bf650f/crates/openshell-sandbox/src/linux/child_seccomp.rs)
denies `kill(0, signal)` and negative-PID `kill` calls. Its rationale is to prevent
workloads from signaling trusted runtime workers through a shared process group.
The checked upstream main revision, `9a85667d0d87e8131b64351ec1fc4eb26e7bb865`,
retains this rule.

ev starts a shell command in a new session and signals `-pgid` to terminate its
whole process group. It currently ignores signal errors and waits for the
process to exit. Under this filter, a stop can wait indefinitely for an
unbounded job. Similar group-signal assumptions exist in
[Git cancellation](../internal/project/git.go),
[MCP cleanup](../internal/mcp/transport.go),
[browser cleanup](../internal/browser/process.go), and
[Claude runner cleanup](../internal/claude/runner.go).

The [`check` command](../packaging/openshell/check/main_linux.go) creates only its
own child group. It probes group liveness and checks termination by SIGTERM and
SIGKILL. A failed check cleans up its one known child using a positive PID and
returns status 2. The child and parent waits are bounded. This positive-PID
cleanup is safe for the probe's single controlled child; it is not a replacement
for stopping an arbitrary agent process tree.

The [`launcher`](../packaging/openshell/start.sh) runs the check under the same
sandbox policy and UID as ev. There is no launcher bypass flag. Passing this
small check is necessary, not sufficient: descendant cleanup and all affected
subsystems still need live validation before calling another runtime supported.

Do not remove OpenShell's protection to make the check pass. Walking `/proc`
and killing individual PIDs races forks, reparenting, and PID reuse. Killing
only the shell leader leaves children. A sound solution needs either safe
workload-scoped group signaling in OpenShell, or a new cancellation design with
trusted process-tree ownership, such as delegated cgroups or a broker. The
latter is broader than this deployment experiment.

## Reproduce the experiment

The checked combination was Linux x86_64, kernel `7.0.0-30-generic`, Docker
`29.8.0`, Go `1.27.1`, ev baseline `ef39e6084bbf1f06c5305ee9778d87a74c290994`,
and OpenShell CLI, gateway, sandbox runtime, and supervisor `0.1.5`. The upstream
release commit is `bdb956f2cd65a635f1294fccf1d138d263bf650f`. Release binary SHA-256
checksums were verified. Tests ran on 2026-10-23 UTC.

Use an isolated OpenShell gateway with its Docker driver on the same machine as
the experiment. The synthetic credential test serves a loopback endpoint on the
gateway host through `host.openshell.internal`; it does not support a remote
gateway. Keep the gateway authenticated. Follow the upstream
[installation guide](https://docs.nvidia.com/openshell/latest/about/installation)
and verify all runtime versions. The checked setup used private XDG config and
state directories, an mTLS gateway on port 18770, and a version-pinned supervisor
image. It did not change a shared gateway or ev server.

From this checkout, with Go, Docker, Python via `uv`, and OpenShell available:

```sh
GOBIN=/tmp/ev-check/bin make install INSTALL_VIEW=
packaging/openshell/build.sh
uv run packaging/openshell/experiment.py --port 17449
```

`build.sh` uses a temporary context containing only two Linux binaries, the
Dockerfile, and the launcher. It does not send the repository, `.git`, local
credentials, or experiment evidence to Docker. Set `GOARCH=arm64` when building
for an arm64 gateway. The base image contains Bash, Git, ripgrep, curl, and CA
certificates. Add project toolchains at image-build time; package downloads are
not allowed by the base runtime policy. This is a development image, not a
published or digest-pinned release artifact.

The experiment accepts `--openshell /absolute/path/to/openshell`, `--ev`,
`--image`, `--arch`, and `--port`. It creates uniquely named disposable sandboxes,
a test image, and a synthetic provider/profile. It uses private client state
under `/tmp/ev-os-*`, never a real model key or a user's repository. It leaves
those resources for inspection and prints cleanup commands. Run the printed
OpenShell commands against the same gateway and workspace.

**An exit status of zero means the known v0.1.5 incompatibility was reproduced,
not that the integration is supported.** The script verifies the guarded
launcher rejects startup, then deliberately runs a bounded fixture without the
launcher in a separate disposable sandbox. Its longest shell job sleeps three
seconds; subprocess calls and HTTP operations also have timeouts. A changed
runtime that no longer exhibits the expected failure makes this characterization
fail and requires revalidation.

Observed results:

| Check | Result |
|---|---|
| Capability probe outside OpenShell | SIGTERM and SIGKILL group checks passed. |
| Guarded startup inside OpenShell | Exit 2, `probe process group: operation not permitted`; ev did not start. |
| Native tool turn through the host forward | Write, edit, and read succeeded; result streamed to the client. |
| Forbidden file access | Reading `/var/lib/dpkg/status` and overwriting `/usr/local/bin/ev` returned permission denied. |
| Host/runtime access | Docker socket absent; private OpenShell bootstrap unreadable. |
| Egress | `example.com` and direct `1.1.1.1` requests denied; supervisor logs identified policy denial. |
| Force-stop, original probe | 119,949 ms waiting for a 120-second job; natural exit 0. |
| Force-stop, bounded reproducer | About 2,949 ms waiting for a three-second job; natural exit 0. |
| Authentication | Missing and incorrect bearer tokens returned HTTP 401. |
| Forward reconnect | Full history and `after=seq` suffix matched the recorded events. |
| Supervised ev restart | A new main-process instance replayed identical events and retained edited files. |
| Credential proxy | Placeholder differed from a synthetic secret; controlled upstream received the substituted secret. Unapproved URL path and copied client binary were blocked. |
| Second-machine client | Linux arm64 Tokyo client completed the fixture turn through an SSH reverse tunnel and OpenShell forward, using private state. |

The fixture is deterministic, not a model quality test. The synthetic credential
probe uses curl and a local HTTP upstream; it does not establish successful paid
OpenRouter inference. A native ev request to OpenRouter passed the profile's
binary and POST-path checks and received HTTP 401 with a deliberately invalid
key. No real provider key was available for a successful live inference check.
Browser execution, real MCP services, authenticated Git, macOS execution, gateway
crash recovery, and resource exhaustion remain unverified.

## Provider authority

The [OpenRouter profile](../packaging/openshell/openrouter.yaml) allows only
`/usr/local/bin/ev` to send `POST /api/v1/chat/completions` and
`GET /api/v1/models` to `openrouter.ai:443`. It is narrower than the upstream
read-write example. `profile lint` accepted it on v0.1.5.

```mermaid
sequenceDiagram
    participant Operator
    participant Gateway as OpenShell gateway
    participant EV as ev inside sandbox
    participant Proxy as Trusted supervisor proxy
    participant API as Approved provider endpoint
    Operator->>Gateway: Import profile and store dedicated credential
    Gateway->>EV: Attach provider and supply opaque placeholder
    EV->>Proxy: Native API request with placeholder bearer token
    Proxy->>Proxy: Check binary, host, port, method, and path
    alt Request allowed
        Proxy->>API: Substitute credential and forward request
        API-->>Proxy: Streaming response
        Proxy-->>EV: Streaming response
    else Request denied
        Proxy-->>EV: Connection or request failure
    end
```

OpenShell 0.1.5 uses native provider endpoints; its former shared inference route
is removed. ev already reads `OPENROUTER_API_KEY` and calls the native OpenRouter
API. No URL rewrite or new ev provider adapter is needed. Use a fresh `EV_HOME`:
an explicit credential selection in `openrouter-auth.json` can override the
injected environment. Attach a provider before starting the server; attaching
later does not add environment variables to an existing process.

The following is the intended operator setup **after cancellation compatibility
is resolved and the remaining checks pass**. The current guarded launcher will
reject v0.1.5. Use a dedicated key with provider-side limits:

```sh
openshell profile lint -f packaging/openshell/openrouter.yaml
openshell profile import -f packaging/openshell/openrouter.yaml
# Set OPENROUTER_API_KEY privately in this operator shell first.
openshell provider create --name ev-model --type ev-openrouter \
  --credential OPENROUTER_API_KEY
openshell sandbox create --name ev-work --from ev-openshell:local \
  --policy packaging/openshell/policy.yaml --provider ev-model \
  --no-auto-providers --restart-policy on-failure \
  --env EV_HOME=/sandbox/config --env EV_STATE=/sandbox/state \
  --env EV_PROVIDER=openrouter --env EV_ROUTINES=off --env EV_MEMORY=off \
  --detach -- /usr/local/bin/ev-openshell-start
```

The credential flag takes the environment-variable name, not the profile's
logical `api_key` name. Never put a real key in `sandbox --env`, an image layer,
or an uploaded ev home. Keeping key bytes outside does not prevent use of the
permitted API or spending: an agent can invoke the allowed ev binary too. The
profile does not distinguish an approved server invocation from agent-launched
ev. Request bodies and model selection remain workload-controlled.

The [base policy](../packaging/openshell/policy.yaml) requires Landlock, uses UID
and GID 1500, makes system paths read-only, and allows writes under `/sandbox`
and `/tmp`. It grants no network endpoints. Provider attachments add their
network authority; inspect the effective policy with
`openshell policy get ev-work --full`. Git hosting, package registries, remote MCP servers, and browser
sites need explicit operator-reviewed grants. A blanket allow rule would lose
much of the intended benefit. Tailscale, background routines, and memory are
disabled in this recipe to keep the initial authority small; local subagents
still share the sandbox's server and default provider.

## Clients and lifecycle

On a compatible runtime, keep a foreground forward in a separate terminal:

```sh
openshell forward service ev-work --target-port 7448 --local 127.0.0.1:17448
```

Register the remote without printing its token:

```sh
openshell sandbox exec ev-work --no-tty --no-login-shell -- \
  cat /sandbox/state/server-token | \
  ev remote add openshell --url http://127.0.0.1:17448 --token-stdin
ev --remote openshell --cwd /sandbox/repo
```

The remote's working directory is inside the sandbox. Upload only selected
repository files; inspect them for credentials first. OpenShell's Git-ignore
filter is not a secret scanner. Do not upload the host's ev/OpenShell config or
state. For the experiment, `--upload` combined with the initial command was
rejected by v0.1.5, so the fixture is baked into a separate test image. Use
`sandbox upload` separately for an already running sandbox.

Pass ev's paths explicitly in `sandbox create --env`: image environment variables
reach its main process but were absent from subsequent `sandbox exec` commands.
`--no-login-shell` avoids user startup files for administrative checks.

```mermaid
flowchart TD
    events["ev appends events under /sandbox/state"]
    restart["ev process restarts in the retained sandbox"]
    replay["ev folds the existing event logs"]
    quiet["Quiesce writers and export config, state, and repo"]
    archive["Private archive outside the sandbox"]
    restore["Restore into an empty compatible sandbox"]
    token["Rotate server token and register a new remote"]
    deletion["Delete old sandbox only after verified export"]
    events --> restart --> replay
    events --> quiet --> archive
    archive --> restore --> token --> replay
    archive --> deletion
```

A client disconnect does not stop ev or its jobs. The forward process can exit
when sandbox readiness changes; recreate it before reconnecting. ev's event
sequence supports replay, but connection recovery is not proof that an
interrupted mutation did or did not happen. Inspect its event history before
retrying.

The experiment used `restart-policy always` to test an intentional `ev stop`.
That setting restarts even an intentionally stopped ev server. Prefer deliberate
lifecycle management for real work. One manual `sandbox start` after main-process
completion failed with `supervisor authentication bundle does not match runtime
session`. Treat stop/start separately from the verified supervised restart.

The tested Docker workload stored `/sandbox` in its writable container layer,
not a separately attached data volume. Do not assume deletion, replacement,
upgrades, or gateway failure preserve it. State includes event logs, attachments,
and any other ev stores under `EV_STATE`; copying just transcript text is not
recovery.

Before deleting an experimental sandbox, stop submitting turns, wait for all
jobs and routines to become idle, and export all application paths. With every
writer quiescent, this was tested on the fixture:

```sh
openshell sandbox exec ev-work --no-tty --no-login-shell -- \
  mkdir -p /sandbox/config
(umask 077; openshell sandbox exec ev-work --no-tty --no-login-shell -- \
  tar --exclude=state/ev.sock --exclude=state/server.lock \
  -C /sandbox -czf - config state repo > ev-work-backup.tgz)
```

Check the command's exit status and the archive before deletion. This is an
application-level export, not an atomic backup while tools are writing. The
archive contains the server token and potentially sensitive prompts, files, and
settings; keep it private. On an empty destination with no ev process running,
upload the archive to `/tmp`, extract it under `/sandbox`, remove
`/sandbox/state/server-token`, then start the guarded launcher. Register the new
token. Never extract over a running server. The experiment restored the edited
repository and event logs into a fresh sandbox; it did not test a live backup
under concurrent mutation.

## Conditions for a supported integration

Resolve safe process-group signaling without weakening OpenShell's trusted
worker protection. Then require fast force-stop, descendant cleanup after the
leader exits, bounded ev shutdown, Git cancellation, MCP cleanup, and browser
cleanup under the same runtime and policy. Re-run reconnect, recovery, and
negative boundary tests on each supported platform.

Also verify successful inference with a dedicated provider key, define and test
stop/start and export/restore procedures for the selected compute driver, and
pin release image digests. Only then should the launcher or documentation be
presented as supported deployment. Until then, the draft is a reproducible
compatibility investigation and a concrete integration design.
