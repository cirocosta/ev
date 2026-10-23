# Managed Linux microVM workers

Proposal for an ev-owned Firecracker provider, based on the Linux lifecycle
proved by [agentbox](https://github.com/cirocosta/agentbox/tree/8c7adb15cef88c1569b5cebf8ff9a8c919ea5e68).
This is an implementation plan, not implemented behavior. The provider creates
machines with ev installed and, when enrollment credentials are supplied, makes
them discoverable through the existing tailnet machine picker.

This work adds deployment and machine lifecycle to the
[session sandbox plan](sandbox-plan.md). It does not replace any milestone of
[#396](https://github.com/cirocosta/ev/issues/396). A working VM is not evidence
that session tools are confined, workspace storage is recoverable, or collection
is safe. The containerd storage experiment remains the first sandbox gate.

## Scope and implementation boundaries

Implement one concrete Linux amd64 Firecracker backend. Use standard library
HTTP over the private Firecracker Unix socket for its small configuration API.
Use the existing `golang.org/x/sys/unix` dependency for Linux primitives. Keep
vsock transport narrow; justify a new dependency only if it removes substantial
socket lifecycle code. Do not import the Firecracker SDK, its OpenAPI/CNI stack,
or agentbox's internal packages.

Agentbox currently provides Firecracker boot, asset verification, persistent
Codex disks and vsock transport. It has no virtual NIC or macOS virtualization
backend. Port the lifecycle concepts into ev. Replace its Codex protocol,
admission and conversation storage with ev's existing server and event model.
A macOS client can use the Linux guest through the existing ev protocol. A native
macOS VM provider is outside this first backend.

Keep three responsibilities separate:

| Component | Responsibility |
| --- | --- |
| `internal/cluster` | Machine operation coordination, journal replay, retention and reconciliation |
| `internal/microvm` | Concrete Linux Firecracker process, disks, network attachment and vsock transport |
| Guest boot entry point | PID 1, mounts, child reaping, service startup and shutdown |

These are proposed package boundaries. Introduce interfaces at actual ownership
boundaries, such as transport or platform operations needed by tests. Do not
create a provider registry or plugin framework for one backend. Platform stubs
return an explicit unsupported error; they never create a different environment.

## Proposed user flow

The following commands are proposed interfaces, not commands available today.
Keep existing `ev machines` as the combined machine list.

```sh
ev cluster check
ev cluster host-plan --output /tmp/ev-host-setup.sh
ev cluster create worker-1
ev cluster start worker-1
ev cluster status worker-1
ev cluster stop worker-1
ev cluster remove worker-1 --delete-data
```

`check` reports KVM access, host architecture, required tools, disk capacity,
network configuration and image compatibility without changing the host.
`host-plan` writes an inspectable setup script and explains the required host
privileges. The operator runs the script separately. Ordinary create/start
commands never invoke sudo, install services or change host firewall/routing.
Host preparation allocates a bounded TAP pool owned by the selected host user
and installs explicit routing/NAT rules for that pool. Record the prepared pool
identity and validate it before attaching a guest. Reject exhausted, replaced or
incompatible preparation; do not take an arbitrary existing interface.

`create` records machine intent, prepares its private disks and starts the guest.
Without enrollment credentials, readiness means a local ev connection through
vsock. Return its machine ID and local endpoint; add it to the host's ordinary
machine list under a distinct managed-machine name. This path needs no Tailscale
key or model credential. It does not promise internet access without prepared
networking or successful model requests without provider credentials.

For enrollment, the proposed optional flag is `--enroll-key-stdin`. Read a
Tailscale auth key from standard input once and send it to the guest over the
private management channel. Never accept the literal key as a command argument.
Wait for enrollment and an admitted ev tailnet probe before reporting network
readiness. A key is required for automatic enrollment; ev does not mint one or
reuse the host's node identity. The machine then appears to existing clients
through ordinary Tailscale discovery and the existing viewer machine picker.

`stop` retains all durable data. `remove --delete-data` explicitly requests its
destruction and reports whether retained session history/workspaces exist.
Require the machine to be stopped and release its active uses first. Refuse a
plain `remove` that would implicitly discard data. Provide operation status and
retry for failed provisioning, enrollment and cleanup. Cancellation after intent
publication leaves a named, inspectable operation rather than an anonymous VM.

## Image, data and identity

Build a versioned worker image containing a static ev guest executable, the
selected kernel and the minimum services. Record SHA-256 identities for every
download and the full image recipe. Agentbox's current pins are starting inputs
for verification, not an assertion that its kernel supports containerd, OverlayFS,
TUN and all required cgroup/network namespace features. Keep asset downloads and
image builds single-flight, staged and durable before publication.

The explicit guest boot entry point runs only as PID 1. Mount proc, sysfs,
devtmpfs, runtime tmpfs and cgroup v2; reap all descendants. Start ev with explicit
`EV_HOME`, `EV_STATE`, directories and environment. Start containerd/runc as guest
system services for the sandbox image. They cannot run inside agentbox's existing
capability-empty workload container. The guest administration plane remains
outside the session sandbox, with its sockets and credentials inaccessible to
session tools. The sandbox plan continues to define workload confinement.

| Resource | Persistence |
| --- | --- |
| Verified kernel and image recipe | Shared immutable cache |
| Private boot root | Disposable; recreated only while the guest is stopped |
| Data disk | Retained ev history, workspace volumes, machine identity and store identity |
| Guest `/run` | Runtime sockets and enrollment input; lost on shutdown |
| Tailnet node state | Private machine data; retained for restart, never part of a shared image |
| Host sockets, process logs and TAP assignment | Runtime incarnation; cleaned after ownership verification |

Use a separate data disk mounted at a fixed guest path. Keep ev histories,
workspace allocations and containerd metadata/snapshot storage on that disk.
This preserves snapshot-parent relationships through restart. Never reconstruct
ready storage from source because a disk or mount disappeared. Report it as lost
or unavailable. Do not move existing host sessions into a guest automatically.
Machine deletion has authority only over that machine's owned files and prepared
network assignment; it cannot release storage in another worker's store.

Generate the machine ID, store ID and enrollment identity independently for each
new machine. Do not implement machine cloning in this slice. Copying an enrolled
data disk would duplicate Tailscale and store identity. A later clone operation
must regenerate identities and reconcile every session binding before publication.

## Networking and enrollment policy

Attach one virtio network device to an explicitly prepared TAP interface. Give
each machine its own address and verify DNS and egress before enrollment. Host
preparation must describe forwarding/NAT policy and exclude host administration
services from guest access. Guest network access and sandbox workload network
access are separate policies. A networked worker does not enable networking in
session containers, whose initial policy remains isolated.

The compatible initial enrollment policy is an untagged Tailscale auth key for
the same user as the intended clients. Existing ev tailnet serving requires a
nonzero user owner and admits devices with that same user ID. Tagged nodes have
no user owner. Reject tagged enrollment with an actionable diagnostic until a
separately reviewed admission design supports explicit worker/controller grants.
Do not weaken owner checks to admit every device on a tailnet.

Keep the enrollment key out of journals, logs, settings, image layers, reusable
bases and command lines. Transfer it through a private vsock management channel,
write only to guest runtime tmpfs if a tool requires a file, and erase the input
after enrollment. Tailscale's durable node state is a credential and stays private
on that machine's data disk. Protect host state directories and published local
sockets with owner-only permissions. Model credentials follow an explicit guest
configuration path; neither host provider configuration nor host secrets are
copied into a machine implicitly.

## Durable authority and recovery

A machine has a durable lifecycle journal with typed events and a fold in
`internal/event`. This journal owns machine intent, allocation generation,
image/data identity, runtime incarnation and cleanup state. It contains no
session state. Each guest session remains authoritative in its own event log;
the host does not mirror its conversation, workspace bindings or runtime fold.
Do not add a mutable JSON snapshot as a second desired-state authority.

Sync intent before external effects and completion after verified effects. The
detached per-machine supervisor is the sole journal writer and owns that
machine's mutable lifecycle state. The host coordinator reads recorded state
and sends bounded commands. Downloads, disk work,
network probes and process joins run outside that owner and report generation
and incarnation back. Reject stale completions. Serialize start/stop/remove and
hold an exclusive data-disk lock across every running incarnation.

Initial creation durably publishes one creation event with its operation,
allocation, image recipe, requested resources and expected guest build/API.
This event requests preparation and the initial boot. A temporary writer syncs
the event before publishing the journal without replacement, then syncs its
directory entry. It closes before spawning the detached supervisor. Only the
supervisor that acquires the journal lock may perform effects. A crash in this
handoff leaves the original pending request.

After preparation, record verified storage inodes before writing the actual
start intent and its configuration identity. Record the exact runtime directory
before launch; `microvm.Start` creates it exclusively and refuses an existing
incarnation. Status reads never trigger restart, process termination or path
deletion. Runtime readiness must match the recorded machine, store, guest build
and API; replay alone does not establish present liveness.

A small per-machine supervisor owns the Firecracker child and data lock. Its
private control socket carries machine ID and incarnation. A CLI disconnect or
host ev server restart leaves the supervisor and guest running; the restarted
coordinator reconnects only after identity verification. Never infer process
ownership from a PID alone. Verify the recorded process start identity,
executable and private API/control endpoint, and reject ambiguous ownership.
If the supervisor disappears, reconcile the exact owned Firecracker process
before reusing its disks. Fence a replacement start while any old writer may
remain. A missing or corrupt journal blocks adoption and deletion.

Pass the locked data-file descriptor to Firecracker as an inherited descriptor
so its lifetime retains the same advisory lock after supervisor death. Verify
that the selected Firecracker release preserves this descriptor. If it does
not, use an independently supervised lock holder; do not ship a release where
supervisor death frees a live writer's lock. Verify contention with an actual
concurrent start after SIGKILL during sustained guest disk writes. Process
identity reconciliation remains necessary for status and safe termination; the
lock alone does not authorize adoption or killing a process.

After an OS reboot, verify retained disks and mark the old runtime stopped.
Restart uses the same data and identity; it does not silently reset files or
claim a clean shutdown. Unexpected guest or supervisor death produces a visible
failure and conservative storage recovery. Use filesystem recovery or report
unavailable storage; never replace the data disk with a fresh one.

Graceful stop first fences admission, stops guest services and background
processes, flushes retained filesystems, then stops and joins Firecracker.
Record a clean-stop acknowledgement only after these steps succeed. Forced stop
records an unclean outcome. Cleanup checks generation, releases only the owned
TAP assignment and removes disposable resources. Failed cleanup remains pending
and retryable. Deleting data needs the additional explicit deletion intent;
cache pressure can never select a retained machine data disk.
If the guest cannot boot, report its retained-session inventory as unknown.
Explicit `--delete-data` authorizes deletion of the owned disk even when its
contents cannot be inspected; diagnostics must state that condition. Never
interpret unavailable guest inventory as proof that the disk is empty.

## Readiness and delivery gates

Readiness has separate local and network results. A running Firecracker PID is
insufficient. Verify the guest management handshake, machine/store identity,
mounted data disk, exact ev API/build, successful local `/v1/info`, and required
containerd/snapshotter capabilities for sandbox workers. Publish network readiness
only after Tailscale enrollment, owner validation and a successful ev probe from
an admitted peer. Show boot, local readiness, enrollment failure, unavailable
storage and pending cleanup in CLI and viewer. A failed network join can leave a
usable local worker, but must never be labeled ready on the network.

Local discovery uses `managed:<machine-id>` with an owner-only Unix endpoint
reported by the local host server. Extend both Go and Rust client endpoint
validators, which currently allow Unix machine endpoints only for `ssh:` names.
Do not accept arbitrary Unix paths from remote discovery. Preserve the ordinary
ev API and WebSocket streams, and reconnect after a supervisor endpoint changes
only after machine/incarnation verification.

The guest starts tailscaled before ev, even for the local-only path. Enrollment
uses the separate management protocol. After enrollment succeeds, perform a
controlled ev restart to establish the tailnet listener; do not assume the
current one-shot listener setup retries. Fence new admission, drain active
requests and retain all journals/workspaces before that restart. Invalidate old
readiness during the transition, then probe local and tailnet endpoints again.
Test delayed enrollment, enrollment failure/retry and restart with retained node
state. If active work prevents a safe restart, expose enrollment as pending
instead of disrupting it silently.

The local API relay intentionally grants the owning host user the same trusted
administration capability as a local ev Unix client, including provider and MCP
configuration. It is not available to session tools or arbitrary guest users.
Enrollment, machine shutdown and disk administration use a separate versioned,
bounded management protocol, not arbitrary commands over the API relay. Guest
PID 1 and containerd run as root; ev's administrative worker service has the
containerd/mount authority required by the sandbox plan. Session processes run
as a separate non-root UID inside that boundary. Private state, provider secrets,
Tailscale state and both management sockets stay outside their mounts. The
initial managed worker must reject ordinary unrestricted cwd sessions; otherwise
they could bypass the confinement that protects this administration plane.

Implement and independently review these slices:

1. Add machine events/fold, process ownership, asset verification and a local
   guest boot with vsock. Prove two independent machines, dirty data across
   stop/start, cancellation and failure before readiness.
2. Add explicit host preparation, TAP attachment and enrollment. Prove DNS,
   egress policy, secret exclusion, unique identities, tagged-node rejection,
   and discovery/use from another machine through existing ev clients.
3. Add recovery, explicit deletion and status/UI integration. Kill CLI, host
   server, supervisor and guest separately. Restart and prove no duplicate
   writers, foreign-process adoption or loss of retained history/workspaces.
4. Add the containerd worker image and complete every remaining sandbox-plan
   gate, including tool confinement, shared child/fork bindings, release,
   recovery, bounded collection and reproducible performance measurements.

Run KVM journeys on the host only if `/dev/kvm` is accessible. An explicitly
created Incus VM is a test alternative when nested virtualization exposes KVM;
verify access inside it before selecting that path. Record the actual CPU,
kernel, filesystem, Firecracker, runtime and snapshotter versions. Missing KVM
is a live-verification blocker, not proof of provider behavior.

Run `make fmt check test`, focused race/recovery tests and scratch installs with
private `EV_STATE` and `EV_HOME`. Verify local transport without enrollment keys,
then test tailnet admission from another machine with separately supplied
credentials. Run available viewer source checks on Linux and record unavailable
native UI verification. Keep measurements and an evidence ledger for both plans;
neither a boot smoke test nor a successful enrollment completes #396.
