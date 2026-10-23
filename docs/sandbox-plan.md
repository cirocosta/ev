# Linux session sandboxes

Implementation plan for [#396](https://github.com/cirocosta/ev/issues/396).
This document describes the intended contract. It is not a claim that the
current server confines tools. Complete the storage experiment before enabling
sandbox sessions; complete explicit release and recovery before enabling GC.

## Delivery order

1. Prove stock OverlayFS storage on a dedicated Linux worker. Build a durable,
   revision-keyed Git base, prepare private writable children, preserve dirty
   state across remount, and delete resources explicitly. Compare with private
   Git directory provisioning. Publish commands, raw samples, environment and
   a continue/change/reject decision. Include fault injection and lease handoff.
2. Add allocation, binding and runtime lifecycle events to the existing fold.
   Add opt-in creation and conservative reconciliation. Connect the concrete
   containerd backend without changing existing cwd or managed sessions.
3. Confine supported tools, propagate bindings to children/forks, and expose
   runtime/storage/cleanup state in CLI and viewer. Prove cancellation, restart,
   missing storage and cross-session isolation through live scratch installs.
4. Prove explicit release under concurrent use and crash recovery. Then add
   bounded ownership collection and separate reproducible-cache eviction,
   admission limits and observable accounting.

Each slice needs independent review and fixes before acceptance. The experiment
is a delivery gate, not a substitute for the supported session integration.

## Initial deployment and threat model

Use an explicitly provisioned Linux worker with containerd 2.3.4, runc 1.5.1,
OverlayFS on ext4 and cgroup v2. These are the initially selected test versions;
record actual guest versions in the experiment report. Use the containerd Go
client and metadata-backed snapshot/lease services. The dependency is justified
by the required lease and task APIs; parsing `ctr` output is not a production API.
Do not install a daemon, change host networking or create a VM implicitly from
session creation. The test VM is explicit development infrastructure.

Initially ev runs beside containerd on the Linux worker; existing ev clients
connect to that server. Remote containerd sockets and shared network mounts are
unsupported. The operator supplies a digest-pinned toolchain image. Mount the
matching, operator-owned ev worker binary read-only from outside all writable
workspaces; record its version with the runtime incarnation. The experiment
must include image-root children and actual tasks as well as workspace snapshots.

The initial threat model is untrusted project scripts and accidental tool
damage within a single operator's worker. Shared-kernel runc is not an
adversarial multi-tenant guarantee. The worker and containerd socket remain
trusted administration capabilities outside the sandbox. The server's event
logs, state, model credentials and environment never enter the container.

Default networking is a private network namespace with no external interfaces.
Network-dependent commands fail until a separately implemented policy grants
access; there is no host-network fallback. Use private PID, IPC, UTS and mount
namespaces, a non-root runtime UID, no capabilities, no-new-privileges, a seccomp
profile, restricted devices and explicit CPU/memory/PID limits. Verify each
property in live tests. Do not claim per-volume disk quotas on OverlayFS/ext4;
report this limit, gate creation on available bytes/inodes, and document that
admission control cannot prevent an active writer from exhausting its store.

## Storage and authority

A volume has a worker identity, store identity, allocation ID and generation.
It is independent of its inputs. One Git input is the experiment workload;
empty and multiple typed inputs remain part of the session integration contract
from [#360](https://github.com/cirocosta/ev/issues/360). Input destinations must be
relative, disjoint and confined beneath the volume. Materialize a multi-input
recipe into one immutable base rather than pretending OverlayFS has several
writable parents. Store identity changes must fail resume visibly.

Keep the existing `WorkspaceIntent` and `git-copy-v1` replay contracts intact.
They describe legacy private Git directories, not generic volumes. New optional
allocation/binding/runtime event payloads carry the sandbox contract. Session
logs and the existing `internal/event` fold are the only desired-state authority.
Containerd labels, leases and mounts are reconciliation evidence. Backend keys
include the generation; neither a user path nor `.git/ev-owner.json` authorizes
privileged deletion.

| Resource | Owner and lifetime |
| --- | --- |
| Immutable source base | Recipe cache; retain while descendants need it |
| Mutable workspace | Explicit retained session bindings; never cache-evict |
| Image layers | Digest-pinned reproducible cache |
| Private container root | Runtime incarnation; survives pause, dies on retirement |
| `/workspace` | Retained volume, shared only by explicit bindings |
| Home, `/tmp`, build cache | Private runtime data; survives pause, dies on retirement |
| Provisioning snapshot | Durable allocation intent and temporary non-expiring lease |

The immutable recipe includes source endpoint, trust scope, exact commit/object
format, full-history/private-administration policy, raw-blob conversion policy,
submodule/LFS policy, input layout, UID layout, filesystem semantics and recipe
version. The initial Git policy retains full ancestry, rejects Git links and
unsupported object formats, and performs no host filters/hooks. No credentials
belong in recipes, labels or source snapshots. A recipe match grants no new
principal access to a private source.

Cold preparation resolves and records source commits before materialization,
holds a per-recipe build slot, prepares under a lease, populates and verifies,
syncs file contents and directory entries, unmounts, commits, attaches cache
retention, and only then releases temporary protection. A failure cannot publish
a partial base. Snapshot commit alone is not a data durability barrier.

Warm creation prepares an active child of the verified committed base. It only
writes and syncs new per-workspace metadata. It must not repeat checkout,
recursive chown, full tree fsync or `du`. Git administration remains private
through copy-on-write, including repack and index changes. Resume verifies the
recorded allocation and mount backing, and never rewrites HEAD, index or files.
Missing previously ready storage is unavailable/lost, not a retryable clean
checkout. Only unpublished staging may be rebuilt.

## Lifecycle and concurrency

Fold separate allocation, binding and runtime states. Record intent before
side effects, and completion after backend success and journal sync. Every
asynchronous result carries the allocation generation and runtime incarnation.
Reject stale results atomically. Provisioning, mount and deletion I/O run outside
the session mutex; the owner validates the generation before accepting results.

A top-level session gets a new allocation. A child or conversation fork acquires
its own durable binding to the same allocation. A closed conversation still owns
its binding until explicit release. Acquiring a binding is fenced against
destruction. Releasing the original owner's binding cannot delete a child's
workspace, and owner history cannot disappear while needed for reconstruction.
Fork publication acquires a fresh target binding under the destruction fence
before exposing the new session. Copied history excludes source allocation and
runtime transitions. The existing `forkHeader` conversion to `DiscoveryContext`
and archive's exclusion of closed dependents cannot implement these semantics
unchanged. Test interrupted fork publication and a closed child that retains
storage after the original owner releases it.

Reconstruct the binding/use index from folded journals on restart. Reserve
destruction in the in-memory coordinator, scan journals outside owner locks,
and validate the reservation epoch before acting. Incomplete/corrupt journal
inventory or failed worker inventory blocks destruction. No extra authoritative
volume database or process-local reference count substitutes for this scan.

Pause stops execution while preserving the root and workspace. Resume reuses
those resources after identity checks. Retirement fences new calls, kills and
waits for all processes, removes network resources, deletes task then container
and private root, and releases active uses. It preserves retained workspace
bindings. The UI must explain that home, temporary data and tool installations
outside `/workspace` disappear on retirement. Closing the containerd client
does not imply that tasks stopped.

Explicit release records the binding's release intent and fences new runtime
activation. Cleanup removes a workspace only when no retained binding, active
use or dependency remains. Partial failure stays pending and retryable after
restart. Logical deletion completion does not claim physical block reclamation.

## Execution boundary

Use a session-owned execution target resolved from folded state. Run native
file/search/edit and shell operations inside the container through a small ev
worker protocol; preserve existing typed results and edit facts. The worker
owns background process handles. Verify worker/store/generation and mount backing
before each operation. Never interpret a container path as a host path.
The same target serves `Session.ReadFile`, `SaveFile`, `ReadSkillFile`,
`SaveSkillFile`, `loadSkills`, `prepareFork` and change previews. These paths
must not access host files merely because they run outside model tool dispatch.

Apply policy before tool construction, approval-effect inspection, preparation
and runtime selection. Hidden tools must reject forged calls. The initial
supported surface includes file tools, shell, plan, questions and explicit
control-plane memory. Model transport stays on the server.

| Surface | Initial sandbox policy |
| --- | --- |
| Browser, MCP, external agent runtime | Reject visibly before starting any host process |
| Remote subagent placement | Reject; local children inherit execution policy and binding |
| Repository instructions and skills | Read through confined workspace access |
| Host-global skills and skill editing | Reject unless separately granted as a narrow capability |
| File editor and change previews | Confined reads/writes; recorded edit paths grant no host authority |
| Diagram validator | Disable until treated as an audited parsing capability |
| Side questions and companion | Recorded context only, no additional execution authority |

Check configuration changes as well as initial creation. Do not allow a session
to switch to an external runtime and bypass confinement. Do not inherit the
server environment on resume. Cancellation may stop observing background work;
retirement must kill all descendants, including processes that call `setsid`.

## Collection and acceptance

Enable collection only after explicit release/recovery tests pass. Keep two
policies: unowned staging/retired roots/released workspaces, and reproducible
cache eviction by age/recency/space budget. Bound work and concurrency. Retain
parents while children exist, and run later passes when dependencies disappear.
Inventory errors never mean an empty store. Live retained volumes never enter
cache eviction. Report pending/failed cleanup, logical deletions, actual available
space/inodes and the limits of shared/exclusive byte accounting.

Acceptance evidence must cover all issue checklists, including:

- Fold/replay legality, stale completion, pinned retry, generation mismatch,
  repeated runtime incarnations and failed/corrupt inventory.
- Failure windows at prepare, populate, sync, commit, lease handoff, activation,
  readiness, release, task deletion, unmount, lease deletion and acknowledgement.
- Concurrent create/resume/fork/release/collection, dirty closed children,
  background writers, and parent release under an active collector.
- Private Git/index/branch/repack, base/sibling isolation, mount replacement,
  symlink/traversal and forged ownership evidence.
- Filesystem/process/socket/secret/network isolation and resource limits.
- Server/containerd restart, partial cleanup and visible retry without host
  fallback or replacement of lost storage.
- Reproducible cold/warm/resume/parallel/high-entry-count workloads, builds,
  large writes, watcher/mmap and storage/copy-up/cleanup measurements. Report
  raw samples and aggregate distributions only with enough repetitions.

Run `make fmt check test`, targeted verbose race tests and live private
`EV_STATE`/`EV_HOME` scratch installs, including a client on another machine.
Viewer source checks are required when affected; record unavailable native UI
verification on Linux. Maintain an evidence ledger against the original issue
so a passing narrow experiment cannot be mistaken for end-to-end completion.
