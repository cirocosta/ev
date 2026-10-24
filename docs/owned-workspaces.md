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
CLI syncs the full intent in private `EV_STATE/blank-requests/` before sending.
Both entry points print `--blank-retry ID` before the request. Retry with the original
`--remote` and no creation overrides; this observes the same binding, not another root.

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

## Configured Git attachment transport
The server advertises `configured-git-attachments-v1` and exposes the following
blocking-client operations. The viewer uses these same operations. All workspace and
catalog CLI commands require an explicit `--remote SERVER` (`local` is supported).
Catalog writes require the executing server's private socket; authenticated remote
transport does not grant configuration authority.

| CLI | HTTP contract |
| --- | --- |
| `ev git-sources list` | `GET /v1/git-sources` |
| `ev git-sources get SOURCE` | `GET /v1/git-sources/{source}` |
| `ev git-sources create SOURCE` | `POST /v1/git-sources` |
| `ev git-sources update SOURCE --expected-revision N` | `PUT /v1/git-sources/{source}` |
| `ev git-sources remove SOURCE --expected-revision N` | `DELETE /v1/git-sources/{source}` |
| `ev workspace inspect SESSION` | `GET /v1/sessions/{id}/workspace` |
| `ev workspace attach SESSION --operation OP --source SOURCE --source-revision N --path PATH` | `POST /v1/sessions/{id}/workspace/attachments` |
| `ev workspace operation get SESSION OP` | `GET /v1/sessions/{id}/workspace/operations/{op}` |
| `ev workspace operation cancel SESSION OP` | `POST /v1/sessions/{id}/workspace/operations/{op}/cancel` |
| `ev workspace operation retry SESSION OP` | `POST /v1/sessions/{id}/workspace/operations/{op}/retry` |

Source create takes a `GitSource` JSON object (`id`, `revision: 1`, `alias`,
`endpoint`, `default_branch`). Update takes `SourceMutation::Update` JSON:
`{"action":"update","expected_revision":N,"source":{...}}`, with source revision
`N+1` and ID equal to the route identity. Delete takes `{"expected_revision":N}`.
List returns active `GitSource` objects; get and mutations return
`GitSourceRecord { source, removed }`, including tombstones on get.

Attach takes `AttachRequest` with the full approved source snapshot, operation,
branch and destination. The route replaces `server` with the executing origin
identity; caller assertions cannot switch hosts. Attach/retry return
`AttachmentSubmission { operation, scheduling_error }`; get/cancel return an
`AttachmentOperation`. Inspection returns `WorkspaceInspection`, including retained
storage journal evidence in `allocation`. All calls require `X-Ev-Client`;
attachment mutations require the existing session-controller claim. Observation and archived
inspection do not claim control or acquire a session journal writer.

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
catalog. Administration routes and CLI commands use this ledger directly.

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
explicit root-level destination (one name, for example `api`; no slash). `--branch` overrides the source default.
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
event records the storage owner's verification before releasing that
fence. A canceled outcome also requires reconciliation, not deletion.

Commit selection is immutable across retries. Ready publication requires a pinned
commit and instance identity; the session owner must verify storage before
journaling it. Cancel admitted before ready fences readiness until reconciliation;
cancel after ready observes ready. Ready and canceled retries are terminal
observations. Archived owners cannot start or retry acquisition. Owner close is
rejected until nonterminal attachment work is canceled and reconciled.

Pending responses must expose operation state rather than imply a ready checkout.
Errors are bounded to 1024 bytes and must be sanitized by the execution owner.
The root cwd stays executable during provisioning and never moves into the
attachment. Inspection must retain partial allocations and resolved ownership.
The owner permits one active stage per session and at most four server-wide
(`MAX_PROVISIONING`). Saturation returns busy without spawning or queuing work.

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
binding. `reserve_admitted` accepts a previously journaled session snapshot and
checks removal without requiring its revision to remain current. Only the session
owner's admission path may use it; normal `reserve` rechecks the full snapshot.
This closes the catalog-edit window between session and storage journals.

## Session owner API

`ev-session` initializes private attachment state under `sessions/.attachments/`:
`sources/`, `volumes/`, and `bindings/`. This is separate from user content and
legacy project catalogs. Source administration transport must enforce the existing
executing-server configuration authority before using this catalog.

The blocking `Session` APIs are:

- `attachment_admit(client, request)`: controller/live/owner admission, current
  catalog snapshot check, durable acceptance, exclusive destination reservation,
  and durable reservation evidence. Same payload/operation observes the existing
  slot. Failed and canceled intents still occupy it.
- `attachment_admit_tool(call, request, cancel)`: the same admission after existing
  permission approval of the concrete source, revision, endpoint, server, branch,
  and destination. Operation identity derives from owner plus tool invocation;
  server identity comes from execution context, not model arguments.
- `attachment_advance(client)`: explicitly performs one storage stage outside the
  state mutex, pins the commit in the session journal, and verifies storage before
  durable bind intent and ready publication. It does not spawn a worker or queue.
- `attachment_retry(client)`: explicitly readmits a retryable failure, retaining
  its snapshot and commit; it does not perform acquisition. Ready and canceled
  return their terminal outcome, including after source removal.
- `attachment_cancel(client)`: journals cancellation before waiting for any active
  stage, reconciles storage, retains partial data, and publishes canceled. Session
  ready admitted first wins; storage ready alone does not defeat cancellation.
- `attachment_inspect()`: reads the session and storage records without starting
  acquisition. Inherited sessions project the authoritative owner's operation.
  Archived inspection includes retained paths and allocation identities.

`attachment_attach` and `attachment_attach_tool` combine admission with an owned
background worker. Their typed `AttachmentSubmission` always reports successful
admission separately from a bounded scheduling error, preserving the operation ID
when capacity or thread creation is unavailable. `attachment_start` explicitly resumes pending acquisition after
restart or a capacity failure. The worker retains its session independently of
observers and drives stages until a terminal result or an error; it never retries
a failed operation. There are at most four worker threads/stages process-wide and
no unbounded queue. A busy start can follow durable admission: inspect/reuse the
same operation ID, never allocate a replacement. Close and shutdown wait for the
owned worker; shutdown interrupts rather than terminally cancels the reservation.

HTTP dispatch runs these blocking methods on blocking workers. Native tools use
the real admitted invocation and `attachment_attach_tool` permission pipeline.
A disconnect is not wired to `attachment_cancel`. `Manager::attachment_inspect` reads unloaded
archives without acquiring a journal writer or running session recovery.

Destination ancestors must already be real directories. Root identity and each
ancestor are checked with descriptor-relative no-follow opens. Reservation creates
an exclusive symlink to a private, initially absent binding gate; user scratch is
never replaced. Device/inode evidence and the exact gate are journaled. After
storage verification, bind intent records the target, then an exclusive gate link
exposes the retained checkout. Only these backend-created binding links are
followed; user-supplied symlink ancestors are rejected. The workspace root and cwd
never change. Tools that intentionally skip symlinks need an explicit attachment
path; this slice does not change recursive search policy.

An interrupted acceptance without reservation evidence is fenced, not adopted by
matching path text. A lost bind response reconciles against recorded intent and
verified storage identity, never directory presence. Conflicting destination or
gate entries fail closed without overwriting them. No API resets or removes an
attempt. Cancellation retains even storage-ready data when session publication
has not won. Close first checks active dependents, stops admission, cancels and
quiesces attachment work, and only then archives. Delete protection is unchanged.

These are server-account filesystem protections, not an OS sandbox: unrestricted
shells can replace links, move directories, or access private state. Such mutation
can fence further binding; it does not grant replacement or cleanup authority.

## CLI request identity and tools

Create a source on its executing machine:

```sh
ev git-sources create api --remote local --alias api \
  --endpoint https://example.com/team/api.git --default-branch main
ev workspace attach SESSION --remote local --operation my-stable-operation \
  --source api --source-revision 1 --path api
ev workspace operation get SESSION my-stable-operation --remote local
ev workspace operation retry SESSION my-stable-operation --remote local
ev workspace inspect SESSION --remote local
```

Update requires all source fields plus `--expected-revision N`; removal requires
that revision too. Both preserve source identity. `get` includes tombstones.
The create revision is 1; update increments the compared revision.

Attach saves the complete request before sending it, in private
`EV_STATE/attachment-requests/OP.json`. Operation names use 1-128 ASCII letters,
digits, hyphens or underscores. Resending the same command reuses that snapshot,
even after catalog edits. Changed payload or server/session under that identity
is rejected locally. After a lost response, observe first; do not invent another
operation. A saved request is evidence of intent, not proof of server acceptance.
Explicit `operation retry` resumes pending work or retries a retryable failure.
`operation cancel` retains partial data and the occupied slot. JSON output reports
`operation.phase` and any `scheduling_error`; accepted does not mean ready.

Native tools are `git_sources_list`, `workspace_inspect`, `volume_attach` and
`volume_operation_get`. Their session and executing server are context-bound.
Attach takes source ID/revision, destination, and optional branch only; operation
identity derives from the admitted turn and invocation. It cannot configure the
catalog, choose endpoints, switch hosts/sessions, or supply clone options.
Approval describes the concrete source revision, endpoint, server, branch and
isolated destination. Read tools do not start acquisition.

## Viewer

Global New session creates a blank root; explicit project/directory actions remain.
Open Workspace in a live or archived record for root, owner, retained allocation
and operation inspection. Refresh/Observe are explicit; idle panels do not poll.
The owner can select a configured source and root-level destination, attach, retry
or cancel; another controller requires a second-click takeover confirmation through
the ordered steering worker. Accepted/Provisioning can resume with the same ID. The complete intent is synced in private `EV_STATE/view-attachments/`
records before sending. Uncertain responses and refused retries retain it. Only a
first-send refusal with an empty inspected slot allows correction. Accepted and
provisioning are not ready. Close retains data; no discard is offered. Source
administration stays in the CLI. The approved [PRD](prds/001-session-first-git-attachment.md)
remains the full acceptance scope, including independent review and live GUI checks.
