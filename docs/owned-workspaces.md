# Owned blank workspaces

## Start without a repository

`ev --blank` creates a session with an empty, private directory on the executing
server. `ev ask --blank PROMPT` uses the same creation path. Choose a remote with
`--remote NAME`. Bare `ev`, explicit `--cwd`, and legacy project creation are
unchanged. `--blank` cannot be combined with cwd or project options.

The server advertises `owned-blank-workspaces-v1`. Clients must check this
capability and must not fall back to legacy general sessions. Send
`POST /v1/sessions` with `{"id":"32-lowercase-hex-characters","blank":true}`
(the ID shown is a placeholder). Reuse the session ID after a lost response.
A duplicate creation observes the existing binding, not another directory.

The session journal records `owned_workspace`: logical `id`, authoritative
`owner` session ID, `root`, and filesystem `device`/`inode` evidence. The logical
ID currently uses the session ID in the workspace namespace; the host path is
not the identity. Creation syncs the private directory before journaling the
binding. No source catalog, Git discovery, or acquisition is needed.

Execution verifies the recorded directory identity. Replacing the directory or
substituting a symlink does not establish a new valid binding. A failed journal
publication never authorizes execution; an allocated directory is retained for
same-ID recovery rather than deleted. This is not an OS sandbox.

`GET /v1/sessions` and session info expose the binding for live and archived
sessions. `owned_workspace_retained` reports that the binding belongs to a closed
session; the legacy `archive.keep_workspace` field still describes legacy Git
cleanup choices, not owned-root deletion. Close retains scratch data and ownership
evidence. Session deletion,
including individual requests made by bulk-delete clients, rejects an owner.
There is no workspace delete, detach, replacement, or garbage collection path.
Legacy close/delete behavior is unchanged.

Local children and forks inherit the owner's binding, not ownership. Owner close
requires active dependents to close first. A child/fork close does not remove the
root. Asides remain nonexecutable and do not inherit an owned workspace.

## Attachment contracts: not yet executable

The shared protocol defines configured sources and the single-slot attachment
state machine. This foundation does **not** advertise
`configured-git-attachments-v1`, run attachment effects, expose attachment routes,
or provide the following commands. Viewer changes are also outstanding.

The following spellings are reserved for the next implementation slices:

| CLI | HTTP contract |
| --- | --- |
| `ev git-sources list` | `GET /v1/git-sources` |
| `ev git-sources get SOURCE` | `GET /v1/git-sources/{source}` |
| `ev git-sources create` | `POST /v1/git-sources` |
| `ev git-sources update SOURCE --expected-revision N` | `PUT /v1/git-sources/{source}` |
| `ev git-sources remove SOURCE --expected-revision N` | `DELETE /v1/git-sources/{source}` |
| `ev workspace inspect SESSION` | `GET /v1/sessions/{id}/workspace` |
| `ev workspace attach SESSION --operation OP --source SOURCE --source-revision N --path PATH` | `POST /v1/sessions/{id}/workspace/attachments` |
| `ev workspace operation get SESSION OP` | `GET /v1/sessions/{id}/workspace/operations/{op}` |
| `ev workspace operation cancel SESSION OP` | `POST /v1/sessions/{id}/workspace/operations/{op}/cancel` |
| `ev workspace operation retry SESSION OP` | `POST /v1/sessions/{id}/workspace/operations/{op}/retry` |

Source create/update take alias, sanitized endpoint, and default branch. Create
uses revision 1; update compares the expected revision and increments it. Removal
retains an identity tombstone and blocks new acquisition, not inspection. Catalog
administration requires executing-server account configuration authority.

`ev-store::git_sources::Catalog` now persists a bounded mutation ledger in a
separate private directory. Independent handles serialize compare-and-write under
a stable file lock. Updates require the expected revision; aliases are unique
among active sources. Removal preserves the last snapshot and a permanent identity
tombstone. Atomic replacement syncs data before publication and the containing
directory afterward. Invalid or incomplete ledgers fail closed, not as an empty
catalog. This backend is not yet connected to administration routes or CLI commands.

The catalog offers admission checks against the full approved snapshot and a
separate acquisition checkpoint that rejects removed identities while allowing
accepted snapshots to survive edits. These checks do not reserve a destination,
append session events, grant permission, or execute Git. Callers must still supply
configuration authority and perform the execution-owner integration below.

Only credential-free `https://` and `ssh://` network endpoint contracts are
accepted. Local paths, `file://`, SCP syntax, URL userinfo, query strings, and
fragments are rejected. Server-side credentials remain outside the snapshot.
Submodules and LFS are not promised.

Attachment admission uses `AttachRequest`: operation identity, full sanitized
source snapshot (including revision), executing server, selected branch, and an
explicit workspace-relative destination. `--branch` overrides the source default.
The owner must check approval, current catalog revision/access/removal, and reserve
an absent destination without following symlinks before journaling acceptance.
`check_attachment_source` checks the concrete approved snapshot against the
current source. Pure fold validation is not filesystem reservation or permission
approval. An unconfigured URL cannot become an attachment source.

The authoritative `attachment` journal event carries a tagged `AttachmentChange`.
Acceptance reserves the sole slot, including failed/canceled operations. Reusing
an operation with the same payload observes it; changed payload conflicts. A new
operation conflicts with the occupied slot. Observation has no transition and
must never start effects.

```mermaid
stateDiagram
    [*] --> Accepted
    Accepted --> Provisioning: start
    Provisioning --> Ready: pinned commit and verified storage
    Accepted --> Failed: failure
    Provisioning --> Failed: failure
    Failed --> Accepted: explicit live retry
    Accepted --> CancelRequested: cancel
    Provisioning --> CancelRequested: cancel
    Failed --> CancelRequested: cancel
    CancelRequested --> Canceled: reconcile
```

Failed observations expose `retryable` and `reconciliation_required`. Retry is
admitted only for a live, retryable failure after reconciliation; a `reconciled`
event records the future storage owner's verification before releasing that
fence. A canceled outcome also requires reconciliation, not deletion.

Commit selection is immutable across retries. Ready publication requires a pinned
commit and instance identity; the future storage owner must verify storage before
journaling it. Cancel admitted before ready fences readiness until reconciliation;
cancel after ready observes ready. Ready and canceled retries are terminal
observations. Archived owners cannot start or retry acquisition. Owner close is
rejected until nonterminal attachment work is canceled and reconciled.

Pending responses must expose operation state rather than imply a ready checkout.
Errors are bounded to 1024 bytes and must be sanitized by the execution owner.
The root cwd stays executable during provisioning and never moves into the
attachment. Inspection must retain partial allocations and resolved ownership.
The future scheduler uses one active operation per owner and at most four
server-wide (`MAX_PROVISIONING`); these constants do not themselves run workers.

## Retained Git allocation backend

`ev-store::git_volumes::Store` reserves storage independently of session roots.
`verify_ready` checks the recorded directory identity before a later binding;
inspection alone reports journal state and is not filesystem verification.
Its atomically replaced ownership journal links the owner and stable operation
payload to one deterministic instance ID, immutable selected commit, and every
attempt path. Intent is synced before creating the instance area, cache, or an
attempt. Independent handles serialize mutation with a stable per-operation lock.
Observation reads only the journal and never runs Git.

After owner admission, call `reserve(catalog, owner, request)`. Same identity and
payload observes the allocation; a changed payload conflicts. Call `advance`
explicitly to select/sync a branch commit, materialize that pinned content, then
verify and publish **storage** readiness. These are separate durable stages.
Retries never reselect after pinning. Interrupted materialization creates another
journaled attempt (maximum 32); all previous partial data stays owned and visible.
Failed stages return errors without discarding the last durable stage. Inspection
returns the attempts even when a stage failed; directory presence is not readiness.

The materializer reuses the managed Git safety internals, not their destructive
staging retry: private Git administration and object copies, raw blobs, no hooks,
external filters, or submodule recursion. Gitlinks are rejected; LFS hydration is
not supported. Public requests accept only catalog network snapshots; local Git
fixtures use a private test seam. Ready retries do not touch files or the index.
`cancel` serializes with stages, retains data, and is terminal unless readiness
was already published. Removal is checked before each new stage and before
materialization; ready/canceled observations remain available after removal.

The allocation journal is storage authority, not a session event or attachment
binding. The next owner integration must enforce approval, owner/live checks,
the single slot, exclusive destination reservation, scheduling limits, sanitized
errors, cancellation/close reconciliation, and session-ready publication. It must
not call `advance` for archived observation. No allocation is moved into a session
root by this backend, and storage readiness alone must not authorize attachment
readiness. There is no cleanup API, automatic recovery worker, or capability claim.

## Next implementation boundary

The source catalog and retained Git allocation backend are available. Connect
owner admission, policy, exclusive path reservation, bounded Git workers,
cancellation, and truthful inspection to the shared transitions. Do not publish
attachment capability until those effects and transport are available. CLI/tool
consumers precede viewer parity. The approved
[PRD](prds/001-session-first-git-attachment.md) remains the full acceptance scope,
including independent review and live verification.
