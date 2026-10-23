# Explicit SSH workers

Status: transport implemented; connection onboarding is under verification.
The verification sections below retain the results of the original transport
implementation. They do not establish the status of the onboarding changes.

## Review decisions

- Start a fresh private Ev-owned SSH master with ClearAllForwardings=yes,
  then request only the intended Unix forward via `ssh -O forward -F /dev/null`
  on that private control socket with ClearAllForwardings=no. Never flatten
  `ssh -G` output: it loses quoting and is not losslessly round-trippable.
- Wire contract: machine `unix` is an absolute local socket path, separate from
  `url`. Only trusted local discovery returns it. Unix transport never implies
  local execution. Canonical identity is always lowercase `ssh:NAME`; no bare
  shorthand and no dynamic identity changes.
- Missing settings/file means empty workers; null/malformed values retain the
  last good set and report diagnostics even with zero workers. Only SSH workers
  hot reload; other settings keep existing behavior.
- Settings writes use optimistic compare then atomic rename, not true CAS; an
  external writer can race the final comparison.
- Private short 0700 directories, StreamLocalBindMask=0177, verified socket mode,
  process-group cancellation including ProxyCommand, bounded stderr and waits.


## Scope

Add explicitly configured, host-local SSH workers alongside Tailscale discovery.
The local daemon owns tunnels; clients use forwarded Unix sockets. Onboarding
adds local SSH-alias suggestions, explicit selected-host checks, and separately
confirmed installation/startup. It adds no network-facing trusted listener,
automatic enrollment, credential copying, or transitive discovery. Session state
remains exclusively events and the existing fold.

## Connection onboarding

The machine selectors and Cluster header expose Find SSH hosts and Add machine
manually. Scan reads literal aliases and bounded Include files; it does not run
SSH or evaluate Match conditions. Selecting Connect performs a read-only check
and verifies a compatible API through a private Unix forward. Advanced fields
provide name, SSH config and socket overrides. The viewer saves only a verified
worker through the existing settings store, preserving unrelated JSON and
reporting conflicting edits.

Trusted-local operations have client-generated IDs, explicit status polling,
bounded lifetime/history, and cancellation. Only one operation runs at a time.
Setup requires a matching completed check, a separate confirmation, and a
single-use previous-operation reference. Neither a retry nor a lost HTTP response
implicitly repeats a mutation. Cancellation may leave setup effects remotely;
the interface must report that uncertainty.

`make install` locally cross-compiles CGO-disabled Linux/macOS arm64/amd64
workers. The daemon embeds an immutable bundle identity, derived from the exact
manifest bytes; each installation has a fresh nonce. The manifest binds target
names to SHA-256 digests. A new bundle is published before the local executable
is replaced, so retained daemons can still use their original bundles.

After confirmation, setup chooses the target OS/architecture and transfers the
matching verified artifact over SSH. A remote digest check precedes execution.
Installation uses a content-addressed user-owned executable and dedicated state,
never the existing PATH binary or an unrelated running server. Startup invokes
`ev serve --tailscale=false` directly, not a session command that could upgrade
an existing daemon. There is no remote compiler, toolchain installation, sudo,
TCP listener, or credential transfer. Setup does not submit a prompt; the started
server retains the remote account's existing provider and routine configuration.

## Native desktop walkthrough

These screenshots show the native macOS app connected to disposable SSH fixtures,
not production machines. The setup screen shows the detected target platform.
The same local bundle contains Linux and macOS workers for arm64 and amd64.

Find SSH hosts lists aliases without contacting them. Select a host and Connect;
the plus action opens manual entry instead.

![SSH aliases found locally, with the selected host named in the Connect action](images/ev-view-ssh-find.png)

The normal flow needs only an SSH host. Advanced keeps custom configuration and
socket paths available without putting them in the main setup path.

![Advanced connection fields, including the disposable fixture's custom SSH config](images/ev-view-ssh-advanced.png)

Installation needs a separate confirmation. Enter on the host field does not
authorize it. Ev transfers the matching local worker rather than building or
downloading one remotely.

![Separate confirmation to install and start a darwin arm64 worker on buildbox](images/ev-view-ssh-setup.png)

After verification and save, the machine appears in Cluster and becomes the
selected execution target. The directory draft remains available; no chat or
provider turn starts automatically.

![The connected SSH worker selected in the new-session form](images/ev-view-ssh-connected.png)

## Configuration

`$EV_HOME/settings.json` gains an `ssh_workers` array, for example:

```json
{
  "ssh_workers": [
    {
      "name": "mini",
      "host": "lima-ev-worker-mini",
      "config": "/Users/example/.lima/ev-worker-mini/ssh.config",
      "socket": "/home/example.guest/ev-mini/state/ev.sock"
    }
  ]
}
```

`name` is a unique user-visible worker identifier; `host` is an existing OpenSSH
alias; `config` is optional and absolute; `socket` is a required absolute remote
Unix path. Reject empty names, duplicate case-insensitive names, reserved `local`,
control characters, hosts beginning with `-`, whitespace in aliases, and remote
socket forwarding syntax (`:`, `%`, `$`, newlines, NUL). Require a conservative alias
character set rather than trying to escape arbitrary SSH destinations. Remote
paths are literal: no shell evaluation, tilde expansion, or environment expansion.
Bound worker count and string lengths. Diagnose malformed config instead of
silently accepting an empty worker set. Preserve the last valid configuration on
invalid reload, with a visible diagnostic; an intentionally empty array removes
all workers.

Names are lowercase and transport-qualified; a local or Tailscale bare name
never collides. Use stable transport-qualified identities such as `ssh:mini`, leaving the host alias
as connection data, so a tailnet device cannot replace a configured target. Do
not merge two transports based only on a remote `/v1/info` name.

## Tunnel and trust boundary

Run the system `ssh` executable directly with an argv array, never a shell:

```
ssh [-F /absolute/config] -n -N -T -M -S /private/temp/control
  -o BatchMode=yes -o StrictHostKeyChecking=yes
  -o ExitOnForwardFailure=yes -o ConnectTimeout=10 -o ConnectionAttempts=1
  -o ServerAliveInterval=15 -o ServerAliveCountMax=2
  -o ForwardAgent=no -o ForwardX11=no -o Tunnel=no
  -o ControlMaster=yes -o ControlPersist=no -o ForkAfterAuthentication=no
  -o PermitLocalCommand=no -o ClearAllForwardings=yes
  -o StreamLocalBindMask=0177 -o StreamLocalBindUnlink=no host-alias

ssh -F /dev/null -S /private/temp/control -O forward
  -o ClearAllForwardings=no -o ExitOnForwardFailure=yes
  -L /private/temp/socket:/absolute/remote/socket host-alias
```

`ClearAllForwardings=yes` removes explicit forwards too, so the intended `-L`
is sent separately through OpenSSH's control protocol. The master is created in
an unpredictable fresh private directory; it cannot reuse an inherited master.
The bounded control command reads no user configuration and cannot establish a
new connection if the master is missing. The original alias configuration is
preserved without reparsing `ssh -G` output, which loses quotation boundaries.
Regression tests inspect effective options and exercise a real isolated local
sshd with inherited forwards and quoted identity/known-host paths.

User SSH configuration is trusted local executable configuration (e.g. ProxyCommand); it is not supplied
by remote machines. Do not disable host-key checks, prompt, allocate a terminal,
forward an agent, or inherit an unrelated master connection. Authentication uses
existing local identities/agent/config. Retained tunnels need no remote command;
explicit onboarding checks and confirmed setup use fixed bounded commands.

Each worker gets a short fresh 0700 temporary directory, with a 0600 local Unix
socket. The directory and endpoint survive SSH-process retries so retained CLI
clients can reconnect; stale socket entries are removed only after the old
process group stops. Verify platform socket permissions and ownership before
exposing the endpoint to clients. Never use a loopback TCP port for the forwarded trusted API. Never
serialize tunnel paths or SSH config through an untrusted network listener.
`GET /v1/machines` remains local/trusted only. The forwarded socket grants the
same authority as SSH access to that remote account's Ev Unix socket; document
that this includes the trusted remote API, not merely session creation.

## Ownership, reload, and cancellation

One background manager owns the worker map and process handles. It observes the
settings file on a bounded interval (no dependency required), validates the whole
new configuration, then cancels removed/changed workers and starts replacements.
No network/disk/process waits occur under a session mutex or on the terminal/UI
owner. Worker startup, health probes, process waits, and shutdown happen outside
that owner. The server context bounds the manager and every child process.
Reap each process exactly once and close idle HTTP transports when replacing it.
Remove the private directory when its worker stops, not between process retries.
Shutdown cancels and waits for all owned workers. Retry failures with capped backoff, canceled immediately on removal.
Never automatically retry a session-creating HTTP request after response loss.

Publish immutable worker snapshots. Only advertise a usable Unix endpoint after
the local tunnel answers `/v1/info` with a supported API. Keep offline configured
workers in machine listings with actionable bounded diagnostics, not secrets or
unbounded SSH stderr. Slow/offline SSH workers must not suppress local sessions
or successful Tailscale discovery. A Tailscale listing error must not discard SSH
results. SSH workers are not included in server-to-server memory sync or exposed
as additional fleet hops; remote `machines` is never recursively followed.

## Integration points

- `internal/server/run.go`: create manager once for the daemon, share it across
  local/tailnet handler construction, and stop it with server context.
- `internal/server/server.go`: explicit optional worker snapshot source; do not
  initialize separate managers per handler.
- `internal/server/machines.go`: trusted-only combined list, including SSH-only
  operation when Tailscale is disabled. Preserve no-tailnet legacy behavior when
  no SSH workers exist if callers/tests depend on its 404 fallback.
- `internal/cli/serve.go`: pass settings path and private state/temp root.
- `internal/client/client.go`: support explicit Unix worker endpoints without
  weakening existing HTTP URL validation, redirect policy, or proxy isolation.
- `internal/cli/machines.go` and CLI target selection: connect Unix targets and
  retain stable transport-qualified machine identity.
- `internal/subagent`: inspect target resolution so machines tool and subagents
  can select explicit local workers without recursively following their peers.
- `view/crates/ev-client/src/lib.rs`: Rust endpoint decoding and `discover` must
  construct Unix clients for worker endpoints; preserve the `local` flag as false
  for remote execution even though the transport socket is local.
- `view/crates/ev-view/src/settings/store.rs`: extend typed form decoding,
  validation, change detection, and atomic merge for the same `ssh_workers` key.
  Preserve unrelated JSON and detect changes before atomic rename. This is an
  optimistic comparison, not true CAS; an external writer can race the last check.
- `view/crates/ev-view/src/settings.rs`: worker editor with add/remove and four
  labeled fields (name, alias, optional SSH config, remote socket); explain that
  Ev must already run remotely and that changes reload locally. Disk operations
  remain off the UI thread. Do not make editing the selected remote server's
  configuration possible through this local settings screen.
- README: prerequisites, SSH host-key enrollment/authentication outside Ev,
  ordinary alias and Lima examples, host-local scope, failures and removal.

## Regression-first verification

Before runtime changes, add failing tests for SSH-only discovery, combined
Tailscale/SSH discovery, and Unix endpoint selection in both client languages.
Use installed OpenSSH with fixture configs and an optional isolated local sshd
for real forwarding tests.
Then cover argv injection, strict authentication/host-key options, no remote
command, config path handling, private socket permissions, untrusted machine-list
access, identity collisions, invalid reload, removal/change cancellation, failed
startup, unexpected process exit/retry, and complete shutdown/reaping. Exercise
Settings round-trip, invalid input, preservation of unrelated fields, conflicting
edits, and unchanged malformed legacy values. Include race tests for concurrent
listing/reload/shutdown. Probes must check HTTP status and API, not just JSON.

Run resource-limited verbose checks:

```
GOMAXPROCS=2 GOFLAGS='-v -p=2' make GOFLAGS='-v -p=2' fmt check test
make view-check view-test
make view-perf
```

Build with `GOBIN=/tmp/ev-check/bin make install`; never overwrite the installed
shared daemon binary. Start isolated local `EV_HOME`/`EV_STATE` with Tailscale off.
Demonstrate list, remote session create/read/cancel, Settings save/reload/remove,
server shutdown and absence of leaked tunnels. On the Mac use the existing Lima
alias/config and socket supplied by the user, without changing the running host
Ev, guest installation, or evbench. Native UI/performance checks require a Mac;
record unavailable checks explicitly rather than inferring success from Linux.

## Implementation verification

- Resource-limited `make fmt check test` passes with verbose Go output and race
  detection. No Go or Rust dependencies added; functions pass complexity checks.
- Rust ev-client: 66 tests pass; Clippy passes. Settings store: 12 tests pass via
  a scratch harness importing the unchanged source module (native viewer cannot
  link on this Linux host).
- Native `make view-check view-test` is blocked on Linux by the existing
  unconditional IOKit/CoreFoundation framework links in `perf/gpu.rs`. An
  all-target/all-feature Clippy run in a scratch copy with only that collector
  stubbed passes, including type-checking the new GPUI worker editor test. This
  is not native UI or performance verification; the native Mac results below
  provide that separate coverage.
- The scratch-installed daemon was exercised with separate EV_HOME/EV_STATE and
  Tailscale disabled, against an unprivileged isolated loopback sshd. Verified
  one owned master, private forwarded socket, inherited forwarding suppressed,
  quoted identity/known-host paths preserved, unexpected master exit/recovery,
  remote session create/list/close, invalid reload retaining the last good set,
  removal/restoration, and shutdown without tunnel processes/directories left.
- Opt into the real tunnel package test with
  `EV_SSH_TEST_CONFIG=/absolute/client-config go test -v -race ./internal/server -run SSH`.
  The config must define `mini` to an isolated sshd on this same host, with
  pre-enrolled host keys and noninteractive authentication. The test serves a
  temporary local Unix API, so a different remote host cannot use its socket.
- Independent implementation review found stale retained viewer clients after
  reconnection and OpenSSH path expansion. Both were fixed and re-reviewed.
  Retained tabs refresh on endpoint changes without losing drafts or retry IDs;
  unchanged endpoints do not invalidate views. Native regressions pass.
- Native macOS tests: 1,131 passed, zero failed, two ignored. All 136 performance
  cases passed; window.switch instructions were +0.6% and allocations -0.7%
  relative to baseline. The machine load exceeded the timing threshold, so timing
  regressions were advisory; this is not quiet-machine timing verification.
- Native scratch installation includes the full viewer. Isolated Mac-to-Lima
  verification passed discovery, session create/list/close, worker removal and
  restoration, and tunnel cleanup. Production binaries/settings, the original
  guest service, and evbench were not changed. No provider turn was attempted.

## PR review follow-up

- SSH-process retries retain the worker's private endpoint; removal or configuration
  replacement still ends its lifetime. The real-SSH regression reconnects through
  a captured socket after stopping the master and checks final directory cleanup.
- Remote socket backslashes are rejected by both validators because OpenSSH's
  forwarding parser treats them as escapes; literal SSH config filenames are not
  subject to that forwarding-only restriction.
- Discovery changes retarget retained file, pending file, skill explorer, preview,
  and session memory clients while preserving their control identities and drafts.
  Generation checks ignore old file/memory responses without retrying mutations;
  interrupted writes show an uncertain-result notice rather than marking a draft saved.
- Inline child feeds restart from zero only when their endpoint changes or an
  existing missing-session retry is due. Every retained parent hears of changes,
  including local parents with remote children; unchanged listings keep the feed.
- The failing review regressions now pass. `make fmt check test` and native macOS
  `make view-check view-test` pass: 1,203 Rust tests passed, zero failed, two ignored.
  Independent follow-up reviews found no remaining functional blockers.
- The scratch-installed CLI recovered an attached terminal after a forced master
  outage both through an isolated local sshd and from Linux to an isolated Mac
  worker. Fresh listings also succeeded; all scratch daemons were stopped. No
  provider-backed turn or production installation/settings change was needed.
- Full native scratch installation of ev and ev-view passed. The subsequent
  138-case `make view-perf` run was not green: six instruction gates and the
  `timeline.open` allocation gate failed; 115 timing cases were unverified at
  load 25.40. No baseline was changed. A focused original-head (`b22ec0d`) control
  also failed the window, sidebar-first-frame, and memory-page-first-frame
  instruction gates. This does not clear the remaining failures; hold merge until
  a quiet performance run and the count-gate investigation are complete.
