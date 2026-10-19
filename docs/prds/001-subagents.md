---
status: implemented
created: 2026-10-18
updated: 2026-10-18
---

# Subagents on any machine

**Status: implemented; historical PRD.** The problem statement, plan, and
progress log below describe the original work. Unchecked acceptance items
are not evidence of completed verification. See [the current design](../design.md#subagents)
and `internal/subagent` for the shipped behavior.

## 1. Purpose

ev runs one agent per session. Large tasks often split into independent
parts: run the test suite on Linux while the Mac keeps editing, research two
approaches at once, build on a machine with more CPUs. Today the model must do
all of that itself, one tool call at a time, on one machine.

The owner has several machines in one tailnet, and ev already discovers them.
This PRD lets the model delegate a task to a subagent, a child session, and
choose where it runs: on the same machine when the task needs local state, or
on another machine when the work is self-contained. To choose well, the model
needs facts about each machine, so every server also publishes a small, cheap
snapshot of its host.

This PRD is the result of comparing three proposals and a gossip study; the
alternatives and why they were not chosen are recorded in Solution Design.

## 2. Goals

- The model can run a task in a child session with one `subagent` tool call
  and receives the child's final answer as the tool result.
- The model can pick the machine: no `machine` argument runs the child on the
  same server; a tailnet machine name runs it there.
- Several `subagent` calls in one model response run in parallel, up to 4.
- Every ev server publishes host facts in `GET /v1/info`: OS, architecture,
  CPUs, load, memory, session counts, and running shells, at no extra request
  for discovery.
- The model sees those facts through a `machines` tool and is told when to
  use another machine.
- A child is a normal session: listed, resumable, attachable, and recovered
  after a crash like any other.
- Interrupting the parent interrupts its children; ask-mode approvals of a
  child are answered from the parent's terminal.

## 3. Non-Goals

- Asynchronous subagents that run while the parent turn ends, and results
  pushed back to the parent as input (proposal 003).
- Subagents of subagents: depth is 1.
- Closing children automatically when the parent closes.
- A Prometheus text endpoint, per-machine metrics history, or scheduling done
  by ev itself; the model decides placement.
- Gossip between servers, through hearsay or a package of our own; machines
  are probed directly.
- Probing whether a repository checkout exists on another machine.
- Per-child model, effort, or permission overrides.

## 4. Solution Design

**One tool, one code path.** The `subagent` tool takes a task and optional
placement. A new package, `internal/subagent`, implements it as a client of
an ev server: the local server over its Unix socket, or another machine's
server over the tailnet. Local and remote children therefore share every
line of create, submit, follow, interrupt, and approval code; the remote case
only adds name resolution. This avoids a second, in-process path that would
drift from the networked one.

**A child is a session.** The runner creates the child with
`POST /v1/sessions`, passing a `parent` link, submits the task as the child's
first input, and follows the child's events without taking control. When the
child's turn ends, the runner returns the child's last assistant message,
bounded, under a header that names the child and how to resume it. The child
keeps its log; the user can `ev resume` it later.

**Derived ids make every step idempotent.** The child id is derived from the
parent session id and the tool call id, and the task input id from the child
id. A retried create returns the same session, a retried submit is accepted
once, and a server that restarts mid-call can name the child from the
parent's log alone. No new event type is needed.

**Parallel fan-out.** The provider already allows parallel tool calls. The
agent loop runs consecutive `subagent` calls of one response concurrently,
at most 4, then records their results in call order. Other tools keep running
one at a time.

**Host facts.** `GET /v1/info` gains a `host` object. Discovery already calls
`/v1/info` on every machine, so the facts arrive with the probe. Values are
read from the kernel without commands or new modules: `/proc` on Linux,
`sysctl` on macOS.

**Cheap discovery.** Discovery keeps probing machines directly, and gets
cheaper: `ev machines` uses the session counts in `host` instead of listing
each machine's sessions, each server remembers the port where a peer last
answered and tries it first, and `/v1/machines` reuses a result younger than
5 seconds, with one refresh at a time. A `machines` call followed by a
`subagent` call then reuses the same discovery.

**Placement guidance.** When the server has a tailnet, the instructions say:
use another machine for self-contained work that needs no local state, prefer
idle machines, put several `subagent` calls in one response to run them in
parallel, and keep work that edits this checkout here. The `machines` tool
shows current facts on demand, so tool specs stay static and the prompt cache
survives.

**Tradeoffs.** A blocking call keeps the parent's turn simple and recovery
per log, at the cost of the parent waiting while children run; parallel calls
recover most of the lost time. Asynchronous delivery (003) stays possible
later because children are already ordinary sessions.

**Alternatives considered.** Three proposals were written and reviewed
independently:

- *Child sessions on the same server* (blocking tool, smallest design). Kept
  as the core, but alone it cannot place work on other machines, which the
  owner requires.
- *Subagents on any machine* (an optional `machine`, one client code path).
  Kept and built in from the start. Its separate `child` event and a policy
  enforced in the fold were cut: the parent link on the child and derived ids
  are enough.
- *An asynchronous team* (five `agent_*` tools, results pushed to the parent
  as a new input mode). Rejected for now: far more machinery, recovery across
  two logs, and pushing results across machines would need servers to dial
  back to parents. Parallel `subagent` calls in one response give most of the
  benefit. Children being normal sessions keeps this possible later.

A gossip layer was also studied, to spread host facts instead of probing.
hearsay, the owner's replication library, solves durable causal replication
in about 13,900 lines, more than all of ev, with its own clocks, wire format,
and listener. A minimal gossip of our own would be about 250 lines. Neither
pays off here: Tailscale already provides membership and connectivity,
gossiped facts are older than a probe, and they can report a machine as usable
when this machine cannot reach it, which is the question placement must
answer. All options cost little below about 50 machines; gossip only wins on
load around 100 or more. The cheap discovery above is the chosen alternative,
and the study's minimal design is the path if ev outgrows probing.

**Rollout.** The API version goes to 4 because the server decodes requests
strictly and older servers would reject the new `parent` field. Discovery
already hides servers of another API version, so a machine not yet upgraded
looks like a machine without ev. All three machines are upgraded together;
gcp-tokyo-01 gets a binary built on the Mac.

**Sequencing.** Host facts and the parent link come first, then the tool
plumbing, the same-server runner, the remote runner, parallel calls,
interrupt and approvals, drops and recovery, the terminal, and live checks.

## 5. Target Architecture

```mermaid
flowchart LR
    subgraph mac["parent machine"]
        P["parent session<br/>agent loop"] --> T["subagent tool"]
        T --> R["internal/subagent<br/>runner"]
        R -- "Unix socket" --> S1["local ev server"]
        S1 --> C1["child session"]
    end
    subgraph xps["another machine"]
        S2["ev server<br/>tailnet listener"] --> C2["child session"]
    end
    R -- "tailnet, same-owner whois" --> S2
    R -. "discovery: /v1/machines<br/>host facts" .-> S1
```

Components and boundaries:

- `internal/event`: `Session.Parent` link; the fold checks its shape only.
- `internal/session`: stores the parent link, reports it in `Info`, gives a
  child no `subagent` or `machines` tool, closes a crashed parent's open
  `subagent` call with the child's id.
- `internal/tool`: defines the `Subagents` interface, the `subagent` and
  `machines` specs, and puts the call id in the context.
- `internal/agent`: runs consecutive `subagent` calls in parallel.
- `internal/subagent` (new): the runner. It imports `client` and `server`;
  `session` receives it through `Deps` as a `tool.Subagents`, so no import
  cycle forms (`client` already imports `session`).
- `internal/server`: `host` facts in `/v1/info`, `Parent` in create requests,
  host facts in `/v1/machines`.
- `internal/client`: a response header timeout for event streams.
- `internal/cli`: wiring, `PARENT` column, host columns in `ev machines`.

```mermaid
sequenceDiagram
    participant M as model
    participant L as parent loop
    participant R as runner
    participant S as child's server
    participant C as child session
    M->>L: subagent {task, machine: "xps"}
    L->>R: Run(call)
    R->>S: POST /v1/sessions {id, cwd, parent}
    R->>S: POST input {id: derived, text: task}
    S->>C: turn.start, user message
    R->>S: GET events (no claim)
    C-->>R: messages, approval?, turn.end
    R-->>L: "subagent 9c0d11aa2b3c on xps: done in 2m14s" + answer
    L-->>M: tool result
```

## 6. Invariants

- A child's log stands alone: its fold, recovery, and replay never read the
  parent's log, and the parent's never read the child's.
- The child id is the first 32 hex characters of
  `sha256(parent session id + "/" + call id)`; the task input id is the first
  32 hex characters of `sha256(child id + "/task")`. A retried tool call
  creates nothing new and submits nothing twice.
- A session with a `parent` link has no `subagent` and no `machines` tool.
- Results of parallel calls are recorded in the order of the calls in the
  model's response.
- Every `subagent` call ends with a recorded tool result, including after a
  parent server crash, where the result names the child id.
- The runner never claims control of a child; a user who attaches to a child
  keeps control.
- `GET /v1/info` stays cheap: it reads loaded sessions and kernel counters
  and never opens session logs.
- Host facts are visible only through listeners that already authenticate:
  the local socket, the token listener, and the same-owner tailnet listener.

## 7. Observability

- The parent's log records each `subagent` call and its result; the result
  header names the child, the machine, the outcome, and the duration.
- The child's log is a normal session log, so `ev sessions` and `ev resume`
  show its work.
- The parent's status row shows `subagent on xps (12s)` while a call waits,
  and `subagents (3)` while several wait.
- `ev machines` prints CPUs, load, available memory, and running sessions per
  machine, so the user sees what the model sees.
- No metrics or dashboards: the facts are read on demand.

## 8. APIs

**`GET /v1/info`** (API 4):

```json
{
  "api": 4,
  "build": "a1b2c3d",
  "name": "xps",
  "host": {
    "os": "linux", "arch": "amd64", "cpus": 16,
    "load1": 0.42,
    "mem_total": 33554432000, "mem_available": 25165824000,
    "sessions": {"running": 1, "approval": 0, "idle": 3},
    "shells": 2,
    "dir": "/home/cirocosta/dev"
  }
}
```

`mem_available` is omitted on macOS. Session counts cover loaded sessions.

**`POST /v1/sessions`** accepts `parent`:

```json
{"id": "9c0d11aa...", "cwd": "/home/cirocosta/dev/ev",
 "parent": {"session": "4f2e...", "machine": "ciros-macbook-air", "call": "call_7"}}
```

The server rejects a `parent` whose session is itself a child with
`400 invalid`: `subagents cannot start subagents`.

**`GET /v1/machines`** entries gain `host` (the object above) when the
machine's server answered.

**Event:** `session.parent`, optional:
`{"session": "<32 hex>", "machine": "<name or empty>", "call": "<call id>"}`.
`session.Info` gains `parent` with the same shape.

**Tool `subagent`:**

```json
{"task": "string, at most 32768 bytes",
 "machine": "optional tailnet machine name; omit to stay on this machine",
 "cwd": "optional; absolute on another machine; default: that server's directory",
 "session": "optional id of an earlier child of this session to wait on"}
```

Result text: a header line, a blank line, then the child's last assistant
message, capped at 16384 bytes with head and tail kept:

```
subagent 9c0d11aa2b3c on xps: done in 2m14s (ev resume 9c0d11aa2b3c)

All 412 tests pass on linux/amd64...
```

Outcomes and texts:

- `done`: the turn ended normally.
- `failed`: `subagent 9c0d11aa2b3c on xps: failed: <turn error>`.
- `interrupted`: `subagent 9c0d11aa2b3c on xps: interrupted`.
- `unreachable`: after 2 minutes without a frame: `... unreachable for 2m;
  it may still run. Call subagent with session=9c0d11aa2b3c to wait again.`
- `timeout`: after 30 minutes: `... still running after 30m. Call subagent
  with session=9c0d11aa2b3c to wait again.`
- Unknown machine: `no machine "foo"; the machines tool lists them`.

**Tool `machines`:** no arguments; returns one line per machine:

```
xps (this machine)
  linux/amd64, 16 CPUs, load 0.4, 23.4 GiB free, 1 running session, dir /home/cirocosta/dev
gcp-tokyo-01
  linux/arm64, 1 CPU, load 0.1, 1.3 GiB free, 0 running sessions, dir /home/cirocosta
```

**Interfaces:** `tool.Subagents` with
`Run(ctx, call tool.Call, request tool.SubagentRequest) (string, bool)`
and `Machines(ctx) (string, error)`; `tool.CallFrom(ctx) tool.Call`.

## 9. Security

- No new credentials or listeners. A remote child is created through the
  same-owner tailnet listener, admitted by `whois`, or a saved token remote.
- Each machine uses its own Codex login. The parent's environment never
  crosses the network; a remote child gets the remote server's environment.
- Host facts reveal load, memory, and session counts to the owner's devices
  only, the same audience that can already run commands there.
- Depth 1 and 4 parallel calls bound how much work one model response can
  start.
- The task text is untrusted input to the child, like any user input; the
  child's answer is untrusted output to the parent, like any tool output.
- Non-goal: sandboxing a child beyond its session's permission mode.

## 10. UX

- `ev machines` gains `CPUS`, `LOAD`, `FREE`, and `RUNNING` columns.
- `ev sessions` gains a `PARENT` column with the parent's short id;
  `ev resume` without an id skips children.
- Attaching to a child shows `ev session 9c0d11aa2b3c on xps | subagent of
  4f2e8a1b3c9d on ciros-macbook-air | ...` in the header.
- The parent's tool line reads `subagent (done | 2m14s) xps: run the test
  suite...`.
- In ask mode, a child's approval appears in the parent's terminal as
  `approve subagent on xps 9c0d11aa2b3c: run make test in /home/...? [y/N]`.
- README "Other machines" explains subagents and placement; `docs/design.md`
  gains a "Subagents" section.

## 11. User Stories

**Dependency Graph:**

```mermaid
flowchart TD
  US001["US-001: Host facts"] --> US002["US-002: Facts in discovery"]
  US003["US-003: Parent link"] --> US004["US-004: Tool plumbing"]
  US004 --> US005["US-005: Same-server runner"]
  US005 --> US006["US-006: Other machines"]
  US002 --> US006
  US004 --> US007["US-007: Parallel calls"]
  US005 --> US008["US-008: Interrupt"]
  US008 --> US009["US-009: Approvals"]
  US006 --> US010["US-010: Drops and limits"]
  US005 --> US011["US-011: Recovery"]
  US003 --> US012["US-012: Terminal"]
  US006 --> US013["US-013: Guidance and docs"]
  US009 --> US014["US-014: Live checks"]
  US010 --> US014
  US011 --> US014
  US012 --> US014
  US013 --> US014
  US007 --> US014
```

### US-001: Host facts in /v1/info

**Description:** As the model's scheduler, I want each server to publish its
host facts so that placement decisions use current load and capacity.

**Context:** Discovery finds machines but says nothing about them. The owner
wants a cheap, scrape-friendly snapshot, similar in spirit to `/metrics`.

**Outcome:** `GET /v1/info` returns a `host` object on Linux and macOS.

**Scope:** host fact readers for Linux and darwin, session and shell counts
over loaded sessions, API version 4.

**Out of Scope:** history, Prometheus text format, checkout probes.

**Dependencies:** None

**Acceptance Criteria:**
- [ ] On xps, `curl -H 'X-Ev-Client: x' --unix-socket ~/.local/state/ev/ev.sock http://ev/v1/info` returns `api: 4` and `host` with `os: "linux"`, `arch: "amd64"`, `cpus: 16`, `load1 >= 0`, `mem_total > 0`, `mem_available > 0`.
- [ ] On the Mac, `host` has `os: "darwin"`, `cpus: 8`, `load1 >= 0`, `mem_total > 0`, and no `mem_available` field.
- [ ] With one running and two idle loaded sessions, `sessions` is `{"running": 1, "approval": 0, "idle": 2}`.
- [ ] `/v1/info` does not open session log files.
  - Verified by a test that lists sessions in a directory with an unreadable log and still answers.

**Verification:**
- [ ] `go test ./internal/server` with a fake host reader.
- [ ] Manual `curl` on both machines as above.

### US-002: Host facts in discovery

**Description:** As a user, I want `ev machines` to show each machine's
capacity, quickly, so that I see what the model sees.

**Context:** Discovery already probes `/v1/info` but discards the body, and
`ev machines` then lists each machine's sessions, two more round trips per
machine; with gcp-tokyo-01 at 174 ms per round trip, `ev machines` takes
about 0.57 s.

**Outcome:** `/v1/machines` entries carry `host`; `ev machines` prints them
without extra requests, remembered ports are tried first, and a recent result
is reused.

**Scope:** keep `Info.Host` in the probe, columns in `ev machines` from
`host.sessions`, remembered port per peer, 5 s result cache with one refresh
at a time.

**Out of Scope:** gossip; background refresh when nobody asks.

**Dependencies:** US-001

**Acceptance Criteria:**
- [ ] `ev machines` prints a header `MACHINE  OS  CPUS  LOAD  FREE  RUNNING  EV`.
- [ ] For xps the row shows `16` CPUs and a load such as `0.4`.
- [ ] A machine without ev shows `-` in the host columns.
- [ ] `ev machines` sends no `GET /v1/sessions` to other machines.
- [ ] With xps and gcp-tokyo-01 running, `ev machines` completes in under 0.4 s; a second call within 5 s completes in under 50 ms.
- [ ] A peer that moved from port 7448 to 7449 is found again on the next discovery.

**Verification:**
- [ ] `go test ./internal/server -run Discovery`, including cache and remembered-port cases.
- [ ] `time ev machines` twice on the Mac with xps and gcp-tokyo-01 running.

### US-003: Parent link on child sessions

**Description:** As a user, I want a child session to record its parent so
that listings and the terminal show which sessions belong together.

**Context:** Children are normal sessions; only the link is new.

**Outcome:** `session.parent` is stored, folded, reported in `Info`, and
validated on create.

**Scope:** event field, fold shape check, `CreateRequest.Parent`,
`Info.Parent` from the fold and from `peek`, depth rule.

**Out of Scope:** CLI display (US-012).

**Dependencies:** None

**Acceptance Criteria:**
- [ ] Creating a session with `parent: {session, machine, call}` stores it in the `session` event and `GET /v1/sessions` returns it in `parent`.
- [ ] A `parent.session` that is not 32 lowercase hex characters returns `400` with code `invalid`.
- [ ] Creating a child whose parent session on the same server is itself a child returns `400` `subagents cannot start subagents`.
- [ ] A session with a parent link offers no `subagent` and no `machines` tool to the model.

**Verification:**
- [ ] `go test ./internal/event ./internal/session ./internal/server`.

### US-004: Tool plumbing

**Description:** As a developer, I want a `tool.Subagents` interface and the
two tool specs so that sessions can offer subagents without an import cycle.

**Context:** `client` imports `session`, so the runner cannot live in
`session`.

**Outcome:** a session with a runner offers `subagent` and `machines`; the
call id reaches the tool through the context.

**Scope:** `tool.Subagents`, `tool.CallFrom`, specs, `session.Deps.Subagents`,
the session keeps its environment for children it starts.

**Out of Scope:** the runner itself.

**Dependencies:** US-003

**Acceptance Criteria:**
- [ ] With `Deps.Subagents` set, the tool specs sent to the model include `subagent` and `machines`; without it, they do not.
- [ ] A fake `Subagents` receives the call id of the model's tool call.
- [ ] A `subagent` call with a task over 32768 bytes fails with `task exceeds 32768 bytes`.

**Verification:**
- [ ] `go test ./internal/tool ./internal/session`.

### US-005: Same-server runner

**Description:** As the model, I want `subagent` without a machine to run a
child on this server and return its answer.

**Context:** This is the core loop; every other story builds on it.

**Outcome:** the runner creates the child, submits the task, follows it, and
returns the bounded final answer under the result header.

**Scope:** `internal/subagent` over the Unix socket, derived ids, create and
submit retries, follow without claim, result extraction and cap, status row.

**Out of Scope:** other machines, approvals, interrupts.

**Dependencies:** US-004

**Acceptance Criteria:**
- [ ] With a fake provider, the parent's tool result starts with `subagent <12 hex> on ciros-macbook-air: done in` and contains the child's answer.
- [ ] Running the same call twice (same parent and call id) creates one child and one input.
- [ ] An answer of 40000 bytes is cut to 16384 bytes with its head and tail kept.
- [ ] A child turn that ends with `error` gives a result with `failed: <error>` and the tool reports failure.

**Verification:**
- [ ] `go test ./internal/subagent` with an in-process server on a temp socket.

### US-006: Subagents on other machines

**Description:** As the model, I want `subagent` with `machine` to run the
child on that tailnet machine.

**Context:** The owner's requirement: placement must be the model's option.

**Outcome:** a machine name resolves through cached discovery; the child runs
on that machine's server.

**Scope:** name resolution (30 s cache), absolute `cwd` rule, error texts,
`machines` tool output.

**Out of Scope:** saved token remotes as targets.

**Dependencies:** US-005, US-002

**Acceptance Criteria:**
- [ ] `subagent {machine: "xps", task: "..."}` from the Mac creates a child on xps whose `parent.machine` is `ciros-macbook-air`.
- [ ] `machine` naming this machine runs the child locally.
- [ ] An unknown machine fails with `no machine "foo"; the machines tool lists them`.
- [ ] A relative `cwd` with another machine fails with `cwd must be an absolute path on xps`.
- [ ] The `machines` tool lists every reachable ev server with its host facts.

**Verification:**
- [ ] `go test ./internal/subagent` with two `httptest` servers and a fake tailnet.

### US-007: Parallel subagent calls

**Description:** As the model, I want several `subagent` calls in one
response to run at the same time so that work fans out across machines.

**Context:** The provider already sends `parallel_tool_calls: true`; the
loop runs calls one at a time.

**Outcome:** consecutive `subagent` calls run concurrently, at most 4;
results are recorded in call order.

**Scope:** the agent loop's call runner.

**Out of Scope:** parallel execution of other tools.

**Dependencies:** US-004

**Acceptance Criteria:**
- [ ] Three `subagent` calls that each take 1 s finish in under 2 s.
- [ ] Results appear in the log in the order of the calls.
- [ ] A fifth concurrent call fails at once with `at most 4 subagents run at once; wait for these first`.
- [ ] A `shell` call between two `subagent` calls runs after the first and before the second.

**Verification:**
- [ ] `go test ./internal/agent`.

### US-008: Interrupt propagation

**Description:** As a user, I want Esc on the parent to stop its children so
that interrupted work stops spending tokens.

**Context:** A blocking call must not outlive its turn.

**Outcome:** cancelling the parent turn interrupts each running child within
5 s and the call ends `interrupted`.

**Scope:** interrupt with a detached budget, user-controlled child case.

**Out of Scope:** closing children.

**Dependencies:** US-005

**Acceptance Criteria:**
- [ ] Esc during a running child ends the child's turn as `interrupted` within 5 s and the parent's result says `interrupted`.
- [ ] When a user took control of the child, the result says `the user controls subagent 9c0d11aa2b3c; it keeps running`.

**Verification:**
- [ ] `go test ./internal/subagent -run Interrupt`.

### US-009: Approvals from children

**Description:** As a user in ask mode, I want a child's approval to appear
in my parent terminal so that children do not wait unseen.

**Context:** In ask mode a child blocks on approvals; nobody watches it.

**Outcome:** the runner relays each child approval to the parent's
`Approve` and returns the decision to the child.

**Scope:** relay, serialization per parent, withdrawal.

**Out of Scope:** approval policies per child.

**Dependencies:** US-008

**Acceptance Criteria:**
- [ ] A child approval shows in the parent as `approve subagent on xps 9c0d11aa2b3c: <effect>? [y/N]`.
- [ ] Answering `y` approves the child's action; `n` or Esc denies it.
- [ ] Two children asking at once are asked one after the other.
- [ ] If the child approval is answered in the child's own terminal, the parent prompt is withdrawn.

**Verification:**
- [ ] `go test ./internal/subagent -run Approval` with ask-mode sessions.

### US-010: Network drops and limits

**Description:** As the model, I want a clear result when a remote child
cannot be reached so that I can decide to wait again.

**Context:** Remote servers restart and networks drop.

**Outcome:** short drops are invisible; long ones and slow children end with
`unreachable` or `timeout` and say how to wait again.

**Scope:** 2 min silence limit, 30 min call limit, stream response header
timeout, follow again after a refused cursor, the `session` argument.

**Out of Scope:** resuming waits automatically.

**Dependencies:** US-006

**Acceptance Criteria:**
- [ ] A remote server paused for 30 s and resumed: the call completes normally.
- [ ] A remote server paused for 3 min: the call returns `unreachable` with `session=<id>`.
- [ ] `subagent {session: "<id>"}` waits on that earlier child and returns its answer.
- [ ] `subagent {session: "<id of another session>"}` fails with `<id> is not a subagent of this session`.

**Verification:**
- [ ] `go test ./internal/subagent ./internal/client`.
- [ ] Live: `kill -STOP` and `kill -CONT` on a test server on xps.

### US-011: Recovery after a crash

**Description:** As a user, I want a parent that crashed during a `subagent`
call to name the child so that its work is not lost.

**Context:** Each log recovers alone; the parent's open call needs a result.

**Outcome:** the recovered parent's result reads `the server restarted before
a result was recorded; subagent 9c0d11aa2b3c on xps may still run; call
subagent with session=9c0d11aa2b3c to wait for it`.

**Scope:** recovery text from the call's arguments and derived id.

**Out of Scope:** restarting the wait automatically.

**Dependencies:** US-005

**Acceptance Criteria:**
- [ ] A parent log that ends with an open `subagent` call loads with that result.
- [ ] A child log that ends mid-turn loads with its turn ended `interrupted`, as today.

**Verification:**
- [ ] `go test ./internal/session -run Recover`.

### US-012: Children in the terminal

**Description:** As a user, I want to see which sessions are children and
from where they came.

**Context:** Children appear in `ev sessions` next to everything else.

**Outcome:** `PARENT` column, `ev resume` skips children without an id, the
attach header names the parent.

**Scope:** `ev sessions`, `ev resume`, attach header.

**Out of Scope:** a tree view.

**Dependencies:** US-003

**Acceptance Criteria:**
- [ ] `ev sessions` shows `4f2e8a1b3c9d` in the `PARENT` column of a child and `-` elsewhere.
- [ ] `ev resume` in a directory whose latest session is a child resumes the latest non-child session.
- [ ] Attaching to a child prints `subagent of 4f2e8a1b3c9d on ciros-macbook-air` in the header.

**Verification:**
- [ ] `go test ./internal/cli`; live check in a terminal.

### US-013: Placement guidance and docs

**Description:** As the owner, I want the model told when to use another
machine so that it parallelizes across machines on its own.

**Context:** Facts without guidance do not change behavior.

**Outcome:** the instructions carry the placement paragraph when the server
has a tailnet; README and design docs describe subagents.

**Scope:** instructions text, README, `docs/design.md`.

**Out of Scope:** model-specific prompt tuning.

**Dependencies:** US-006

**Acceptance Criteria:**
- [ ] The instructions include the placement paragraph only when the server serves a tailnet.
- [ ] README "Other machines" and a design "Subagents" section describe the tool, placement, limits, and recovery.

**Verification:**
- [ ] `go test ./internal/session -run Instructions`; docs review.

### US-014: Live verification across machines

**Description:** As the owner, I want subagents proven between the Mac, xps,
and gcp-tokyo-01 so that the feature works in practice.

**Context:** Unit tests cannot show provider behavior or real networks.

**Outcome:** recorded evidence of local, remote, parallel, interrupted,
ask-mode, dropped, and recovered subagents.

**Scope:** live runs with a private `EV_STATE`, an independent review.

**Out of Scope:** load testing.

**Dependencies:** US-007, US-009, US-010, US-011, US-012, US-013

**Acceptance Criteria:**
- [ ] A parent on the Mac fans out to xps and gcp-tokyo-01 in one response and both results return.
- [ ] Codex emits parallel `subagent` calls when asked to parallelize; the evidence notes how often.
- [ ] Esc, ask mode, a 3-minute drop, and a parent crash behave as in US-008 to US-011.
- [ ] An independent review finds no unresolved blocking issue.

**Verification:**
- [ ] Session logs and terminal captures saved under `.agi.local/`.

## 12. Implementation Tasks

**Dependency Graph:**

```mermaid
flowchart TD
  T001["T-001: Host facts"] --> T003["T-003: Facts in discovery"]
  T002["T-002: Parent link"] --> T004["T-004: Parent in server"]
  T004 --> T005["T-005: Tool plumbing"]
  T005 --> T006["T-006: Runner, same server"]
  T005 --> T007["T-007: Parallel calls"]
  T006 --> T008["T-008: Runner, other machines"]
  T003 --> T008
  T006 --> T009["T-009: Interrupt"]
  T006 --> T010["T-010: Recovery"]
  T004 --> T011["T-011: Terminal"]
  T009 --> T012["T-012: Approvals"]
  T008 --> T013["T-013: Drops and limits"]
  T008 --> T014["T-014: Guidance and docs"]
  T012 --> T015["T-015: Live checks"]
  T013 --> T015
  T010 --> T015
  T011 --> T015
  T014 --> T015
  T007 --> T015
```

### T-001: Host facts

**Depends on:** None

**Parallel group:** wave-1

**Write scope:** internal/server/host.go, internal/server/host_linux.go, internal/server/host_darwin.go, internal/server/host_test.go, internal/server/server.go

**Read scope:** internal/session/session.go, internal/shell/shell.go

**Handoff context:** add `Info.Host`, readers without new modules, counts over loaded sessions only; bump `API` to 4.

**Acceptance Criteria:**
- [ ] `go test ./internal/server` passes with a fake reader test.
- [ ] `GET /v1/info` on Linux and macOS returns the fields of section 8.

### T-002: Parent link in events

**Depends on:** None

**Parallel group:** wave-1

**Write scope:** internal/event/event.go, internal/event/state.go, internal/event/state_test.go

**Read scope:** docs/design.md

**Handoff context:** add `Session.Parent`; the fold validates id shapes only.

**Acceptance Criteria:**
- [ ] A session event with a malformed parent id is rejected by the fold.
- [ ] `go test ./internal/event` passes.

### T-003: Host facts in discovery

**Depends on:** T-001

**Parallel group:** wave-2

**Write scope:** internal/server/machines.go, internal/cli/machines.go

**Read scope:** internal/server/host.go

**Handoff context:** keep `Info.Host` from the probe; print the new columns from `host.sessions`; remember each peer's last working URL and try it first; cache `/v1/machines` results for 5 s with one refresh at a time.

**Acceptance Criteria:**
- [ ] `ev machines` prints `CPUS`, `LOAD`, `FREE`, `RUNNING` and makes no session list requests to other machines.
- [ ] A second `ev machines` within 5 s completes in under 50 ms.
- [ ] `go test ./internal/server -run Discovery` passes.

### T-004: Parent link in sessions and the server

**Depends on:** T-002

**Parallel group:** wave-2

**Write scope:** internal/session/manager.go, internal/session/session.go, internal/session/session_test.go, internal/server/create.go

**Read scope:** internal/server/server.go

**Handoff context:** move create handling into `create.go` to keep write scopes apart; store, report, and validate `parent`; reject nested children.

**Acceptance Criteria:**
- [ ] Creating a child of a child returns `400` `subagents cannot start subagents`.
- [ ] `Info.Parent` is filled for loaded and unloaded sessions.

### T-005: Tool plumbing

**Depends on:** T-004

**Parallel group:** wave-3

**Write scope:** internal/tool/subagent.go, internal/tool/tool.go, internal/session/turn.go

**Read scope:** internal/agent/agent.go

**Handoff context:** `tool.Subagents`, `tool.CallFrom`, specs, `Deps.Subagents`; no tool for sessions with a parent.

**Acceptance Criteria:**
- [ ] Specs include `subagent` and `machines` only with a runner and no parent.
- [ ] `go test ./internal/tool ./internal/session` passes.

### T-006: Runner on the same server

**Depends on:** T-005

**Parallel group:** wave-4

**Write scope:** internal/subagent/subagent.go, internal/subagent/subagent_test.go

**Read scope:** internal/client/client.go, internal/client/follow.go

**Handoff context:** derived ids, create, submit, follow without claim, result format; status row through the tool context.

**Acceptance Criteria:**
- [ ] The US-005 criteria pass in `go test ./internal/subagent`.

### T-007: Parallel subagent calls

**Depends on:** T-005

**Parallel group:** wave-4

**Write scope:** internal/agent/agent.go, internal/agent/agent_test.go

**Read scope:** internal/tool/subagent.go

**Handoff context:** run consecutive `subagent` calls concurrently, at most 4; record in call order.

**Acceptance Criteria:**
- [ ] The US-007 criteria pass in `go test ./internal/agent`.

### T-008: Runner on other machines

**Depends on:** T-006, T-003

**Parallel group:** wave-5

**Write scope:** internal/subagent/remote.go, internal/subagent/remote_test.go, internal/cli/serve.go

**Read scope:** internal/server/machines.go, internal/tailnet/tailnet.go

**Handoff context:** resolve names through cached discovery; wire the runner in `serve`.

**Acceptance Criteria:**
- [ ] The US-006 criteria pass with two `httptest` servers.

### T-009: Interrupt propagation

**Depends on:** T-006

**Parallel group:** wave-5

**Write scope:** internal/subagent/interrupt.go, internal/subagent/interrupt_test.go

**Read scope:** internal/session/session.go

**Handoff context:** detached 5 s budget; report user control.

**Acceptance Criteria:**
- [ ] The US-008 criteria pass in `go test ./internal/subagent -run Interrupt`.

### T-010: Recovery text

**Depends on:** T-006

**Parallel group:** wave-5

**Write scope:** internal/session/recover.go, internal/session/recover_test.go

**Read scope:** internal/session/turn.go

**Handoff context:** move `closeCallsLocked` into `recover.go`; name the child for open `subagent` calls.

**Acceptance Criteria:**
- [ ] The US-011 criteria pass in `go test ./internal/session -run Recover`.

### T-011: Children in the terminal

**Depends on:** T-004

**Parallel group:** wave-5

**Write scope:** internal/cli/sessions.go, internal/cli/attachment.go

**Read scope:** internal/session/session.go

**Handoff context:** `PARENT` column, `findLast` skips children, attach header.

**Acceptance Criteria:**
- [ ] The US-012 criteria pass.

### T-012: Approvals from children

**Depends on:** T-009

**Parallel group:** wave-6

**Write scope:** internal/subagent/approve.go, internal/subagent/approve_test.go

**Read scope:** internal/session/turn.go

**Handoff context:** relay through the parent turn's `Approve`; serialize per parent; withdraw.

**Acceptance Criteria:**
- [ ] The US-009 criteria pass in `go test ./internal/subagent -run Approval`.

### T-013: Drops and limits

**Depends on:** T-008

**Parallel group:** wave-6

**Write scope:** internal/subagent/wait.go, internal/subagent/wait_test.go, internal/client/client.go

**Read scope:** internal/client/follow.go

**Handoff context:** silence and call limits, response header timeout, refused cursor, `session` argument.

**Acceptance Criteria:**
- [ ] The US-010 criteria pass in `go test ./internal/subagent ./internal/client`.

### T-014: Placement guidance and docs

**Depends on:** T-008

**Parallel group:** wave-6

**Write scope:** internal/session/instructions.go, README.md, docs/design.md

**Read scope:** internal/server/host.go

**Handoff context:** placement paragraph only with a tailnet; document the feature.

**Acceptance Criteria:**
- [ ] The US-013 criteria pass.

### T-015: Live verification

**Depends on:** T-007, T-010, T-011, T-012, T-013, T-014

**Parallel group:** wave-7

**Write scope:** .agi.local/evidence/subagents/

**Read scope:** CONTRIBUTING.md

**Handoff context:** upgrade all three machines together; use a private `EV_STATE` for drop tests; get an independent review.

**Acceptance Criteria:**
- [ ] The US-014 criteria pass with saved evidence.
- [ ] `make fmt check test` passes on the Mac.

## 13. Open Questions

- How often does Codex emit several `subagent` calls in one response? If
  rarely, parallelism needs a follow-up such as asynchronous children.
- Should children close when their parent closes, or stay inspectable as in
  this PRD?
- Should a child's token usage be shown on the parent's turn?
- Should the 4-call and 30-minute limits move to `~/.ev/settings.json`?

## 14. Progress Tracking

- 2026-10-18: PRD created after three proposals (child sessions, subagents on
  any machine, an asynchronous team) and an independent review that
  recommended the blocking child session with the machine option built in,
  parallel calls instead of an asynchronous team, host facts in `/v1/info`,
  and derived child ids. The owner set two requirements: the model can choose
  another machine, and machine facts come from one cheap endpoint. Verified
  before writing: gcp-tokyo-01 reaches the Mac and xps over the tailnet; the
  provider sends `parallel_tool_calls: true`; all three machines have Codex
  logins.
- 2026-10-18: Gossip studied and rejected (hearsay and a minimal package of
  our own); discovery gets a remembered port, host session counts, and a 5 s
  cache instead. Measured: `ev machines` 0.57 s with gcp-tokyo-01 at 174 ms
  per round trip.
