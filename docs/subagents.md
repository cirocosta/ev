# Subagents and shared task trees

Native ev sessions can delegate at any depth with `subagent`. A child receives
only its self-contained task, not the parent's conversation. Only a root session
can ask the human. Hosted runtimes and pod sessions do not offer the native
subagent tool; check `session_self.tools` before scheduling.

## Scheduling and ownership

A new task returns a child handle promptly. Results arrive at the immediate
parent's safe turn boundary. Give `session` without `task` to wait, or give
`action: "stop"` with `session` to request cancellation. Only the immediate parent
owns these wait, stop, and result operations. A wait timeout does not stop work;
a stop response does not prove the task has ended.

All descendants share the root's active-subagent budget. The default is 50, not a
ceiling. Any model in the tree can provide `max_active_subagents` on a new task to
change that limit. It must be a positive integer representable as an unsigned
32-bit value. Lowering it does not cancel existing work; further starts fail
admission until capacity becomes available or a later task raises the limit.
A refused task never launches. Start a new task after capacity changes; retrying
that identity returns its original decision. Whitespace-only tasks are invalid
and never create a delegation intent.

A fork is a new independent root with a fresh default budget. Its retained
history does not transfer ownership of source children, inputs, or reservations.
Forks and descendants can share files. Keep one writer per checkout; a session
boundary is not filesystem isolation.

## Durable admission and uncertainty

The root's server journals the shared limit and each reservation. The parent
journals its frozen task and limit before asking the root for capacity. Local and
remote followers reserve before creating a child or submitting its task. Retries
reuse the child and accepted-input identities; they do not reapply an old limit.

Starting, running, unreachable, and uncertain launches retain capacity. The root
releases a reservation only after reading the actual delegated task's first
terminal outcome, a durable close without task acceptance in one coherent child
snapshot, or proven pre-launch failure and child absence. Parent turn completion,
a timeout, a missing journal alone, and a stop request are not release proof.
A released retry can observe existing accepted work but cannot recreate a missing
child or resubmit an unaccepted input.

A closed root rejects a new descendant launch with an exact no-admission response
from its owner. The parent records a terminal error without launching; fork the
open descendant for a new independent tree. Prior admission decisions remain
replayable after closure. A generic closed-owner error, timeout, or transport
failure is not that proof and keeps the original launch retryable and counted.

`session_self` reports `active_children` for direct owned delegations separately
from `subagent_tree.root`, `limit`, `active_reservations`, `available`, and `notes`.
Unavailable coordination reports unknown shared values rather than zero usage.
The legacy `max_active_children` field is null: no separate per-parent limit
exists.

Close and archive reject a parent with unfinished owned launches or children
before setting its closing fence. A root also reconciles its ledger and rejects
unresolved tree reservations. Deletion requires the root's release acknowledgement
for the member and its owned launches before journal removal. Delete dependent
sessions before their parent, including remote children whose tasks already
released capacity. The parent verifies remote journal absence explicitly before
its deletion fence; a timeout or ambiguous not-found keeps ancestry evidence.
Refused reservations authorize no child and need no remote absence check.
Reconnect unavailable machines, wait for tasks, or stop work through its immediate
parent before retrying. These fences deliberately retain evidence during partitions.
Server shutdown is restartable and does not close sessions or discard launch intents.

## Passive peer access

`session_list`, `session_read`, and `session_send` verify exact bidirectional
parent bindings through every hop to a common root. Retained root membership is
only a candidate list; each target, including the root, needs verified ancestry.
Incomplete or unreachable verification appears in tree-list notes and does not
grant access. These authorization reads never load, recover, reconcile, or wake
owners. Mail is durable data and does not wake an idle recipient.

Outside-tree access still follows `approvals.sessions`, including outside-tree
evidence attached to mail. Knowing an ID or sharing a directory is not proof of
membership. A failed or unavailable membership check does not bypass that policy.

The account-trusted `POST /sessions/{id}/coordination` route supports passive
identity, binding, task evidence, and retained-member reads. Reservation, status,
and explicit binding resume can load owners and reconcile durable work. The
route does not expose unchecked ledger mutations or provide cryptographic parent
authentication beyond existing account access. Identity evidence includes durable
`closed` state from the same journal snapshot as task acceptance. A reserve
response with `kind: "admission_closed"` echoes the exact rejected request in
`value`; only this owner-checked response proves a closed root never admitted that
identity. An HTTP closed error alone does not.

Implementation: [delegation](../crates/ev-session/src/delegation.rs),
[coordination](../crates/ev-session/src/coordination.rs),
[root ledger](../crates/ev-session/src/root_ledger.rs), and
[peer tools](../crates/ev-session/src/peers/tools.rs).
