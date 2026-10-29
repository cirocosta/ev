# Proposed fleet filesystem contract

This is a design to implement, not an existing API reference. T-102 freezes the
wire schema, concrete limits and route table before server mutation work.

## Verified baseline

- `ev-server/src/routes.rs:190-202`: session/skill text, directory, Git and image routes.
- `ev-server/src/api.rs:161-235`: trusted Unix socket, bearer or owner-device authentication.
- `ev-session/src/files.rs:150-219`: captured-skill resolution, session action and idle-save gate.
- `ev-session/src/files.rs:223-318`: temporary write, version recheck, rename and uncertain post-commit errors.
- `ev-client/src/file.rs`: no automatic save retries; no general filesystem mutation client.
- Text currently means regular UTF-8 without NUL, at most 1 MiB. Images are bounded separately.
- Existing list/picker code is not complete enumeration: limits, ignored paths,
  hidden-directory skipping, symlink omission and non-UTF-8 errors apply.

## Authority and identity

The human acts through the owning machine's EVServe OS account. A connection to
machine A must never reinterpret a path against machine B or the viewer's disk.
The initial explorer cwd is not an authorization sandbox.

Use a typed filesystem origin containing stable server/machine identity and an
explicit namespace. Machine filesystem access is independent of session
execution/control. Existing session-workspace and captured-skill namespaces
remain adapters with their current identity and lifecycle checks. Pod paths
are a different authority; never resolve a pod path on the host by accident.

A server-issued resource reference binds namespace, resolved identity and path
representation. Authenticate and revalidate policy on every request; possession
of a handle is not authorization. Endpoint addresses and client IDs are not
durable identity. Reconnect replaces transport, never a dirty document's origin.

Define the operation authority as the stable server-owner domain: server
identity plus owning OS account. Existing trusted-socket, bearer and owner-device
admission all admit that owner domain; they do not establish distinct human
identities. Admitted owner clients may query that domain's operation records.
Token rotation/reconnect preserves the domain; server identity/account changes
do not. T-102 must expose this authenticated context explicitly and test each
transport. Do not derive it from `X-Ev-Client` or invent per-device isolation.

Freeze a versioned recovery key before persisting new drafts: server-owner
domain, origin namespace and resolved resource/path identity. Define legacy
session/skill-key migration and alias collisions. One mutable document model
owns each resolved file; duplicate opens focus an existing mount, while an
explicit split shares buffer/undo state with independent view selection/scroll.
If two recovered dirty records resolve to one file, preserve both versions and
require explicit reconciliation; never select one by timestamp and discard the other.

The server advertises filesystem operations and limits on an authenticated
capability surface. Enable account-wide human filesystem access explicitly;
use existing transport authentication, not an `X-Ev-Client` naming convention.
Keep model-tool approval paths unchanged and avoid claims of isolation from
arbitrary code already running under the same OS account.

## Proposed API families

Reserve an additive `/v1/fs/...` family, subject to T-102 route review. The
existing `/v1/sessions/{id}/file` and skill routes remain compatible adapters.
All filesystem endpoints are proposals until implemented and documented.

| Surface          | Contract                                                                                              |
| ---------------- | ----------------------------------------------------------------------------------------------------- |
| capabilities     | Supported operations, path codecs, bounds, metadata/link guarantees, read/write reasons               |
| resolve / stat   | Resolve explicit origin/path; report object type, identity, version, permissions, size and link facts |
| entries          | Complete paginated directory listing; stable cursor rules and explicit invalidation                   |
| content          | Bounded text/range reads; version returned with representation                                        |
| mutations        | Typed create/replace/patch/mkdir/rename/move/copy/delete requests with operation ID and preconditions |
| operations/{id}  | Durable known operation outcome or explicit expired/unknown result; no inferred failure               |
| transfers        | Bounded binary upload/download and cross-origin copy jobs; progress, cancel and reconciliation        |
| search           | Bounded filename/content search with scope, limits, continuation and partial-result facts             |
| changes          | Bounded watch/invalidation stream with reconnect token and overflow/rescan indication                 |
| metadata / links | Negotiated ordinary mode, timestamp, link and platform-metadata operations                            |

Common response facts: machine/origin, resource/path identity, returned version,
operation ID where relevant, completeness/continuation, and capability/reason.
Errors use stable codes; UI does not infer type by matching English prose.
Separate not-found, not-regular, denied, unsupported, too-large, invalid-path,
conflict, replaced-root, offline, partial, cancelled and unknown outcome.

## Complete operation matrix and rollout

| Operation              | First supported contract                                                   | Later extension / limit                                                 |
| ---------------------- | -------------------------------------------------------------------------- | ----------------------------------------------------------------------- |
| stat / lstat / resolve | Explicit type, resource identity, version and advisory capabilities        | Lossless platform path and metadata facts                               |
| list                   | Complete paginated entries, including explicit hidden/ignored filters      | Watch-backed invalidation; never picker-style silent omission           |
| text read              | Bounded UTF-8 read, baseline/version, no Git subprocess requirement        | Range/paged preview with negotiated limits                              |
| create text            | Create-only; parent exists; never overwrite                                | Template/empty new-file UX and explicit intermediate-directory creation |
| replace text           | Existing-file version precondition, atomic publication where supported     | Metadata-preserving policies; hard-link behavior explicitly negotiated  |
| patch                  | Versioned server-validated edits; one atomic resulting text replacement    | No unversioned search/replace against a moving target                   |
| mkdir                  | Create-only, explicit parents flag and result for each created directory   | Idempotent reconciliation, not blind retry                              |
| rename / move          | Same-origin no-clobber default; source and destination preconditions       | Cross-filesystem move is copy plus explicit source deletion             |
| copy                   | Explicit destination/overwrite policy, recursive limits and progress       | Cross-machine transfer with separate source/destination authorities     |
| delete                 | Permanent, exact target/version, explicit recursive scope and confirmation | Batch partial results; no trash and no silent fallback behavior         |
| name/content search    | Explicit root, include/exclude/hidden/link policy, limits and continuation | Cancellation and bounded incremental results                            |
| binary / large files   | Stream/range download and staged upload; bounded memory                    | Resume only against identified content and an operation status contract |
| symlinks               | lstat/readlink first; explicit follow versus operate-on-link choice        | Create/update links only with server-side path/race policy              |
| permissions / metadata | Ordinary chmod/timestamps where OS permits; advertise exact support        | ACL/xattr/ownership preservation or explicit refusal, never silent loss |
| change feed            | Cache invalidation only; bounded subscription and rescan on overflow       | No promise to observe every intermediate write or authorize a mutation  |

Minimum type/link/lossless-name representation and metadata/hard-link detection
are core T-105 gates, not deferred safety work. Early listing is complete only
if it represents every supported entry or explicitly reports a limitation.
Before replacement, preserve promised metadata or refuse with a precise reason.
Later T-204/T-205 add richer operations, not retroactive protection.

Special devices, sockets, FIFOs and a general privileged ownership API are not
part of the editor. Represent them truthfully and refuse unsupported content
operations without blocking on device reads. Do not advertise arbitrary-file
text editing simply because a binary download is possible.

## Paths and filesystem semantics

- Carry invocation spelling and server-resolved identity separately.
- Local launch captures cwd before spawning. A remote relative path requires
  an explicit remote cwd; do not transplant a local cwd to another host.
- Whole-account access does not justify unsafe string-prefix checks. Traverse
  through validated descriptors/handles and verify the intended object at use.
- Resolve links on the server, show link/target facts, and make the mutation
  target explicit. Never reinterpret a displayed symlink as permission to
  replace its target silently. Test link swaps and replaced parent directories.
- Preserve case and Unicode spelling. Do not normalize two distinct names into
  one identity. For Unix non-UTF-8 names use a negotiated lossless path codec;
  legacy UTF-8-only clients must refuse explicitly rather than replace bytes.
- Machine APIs do not inherit the legacy blanket `.git` exclusion accidentally;
  they follow the approved account scope and operation confirmation contract.
- Managed workspace readiness/removal and pod ownership remain explicit facts.
  Do not use a path alias to circumvent a lifecycle refusal in that namespace.
- Evaluate root removal/replacement and mount changes before reusing handles.

## Immediate saves and concurrent writers

Human saves do not claim, pause or interrupt a session. Remove session idleness
as the authority only after extracting the filesystem transaction boundary.
Do not delete one `if` and retain hidden dependence on session closure/control.

Keep the loaded baseline and version. Validate content and supported metadata
before mutation, serialize participating writes per resource, stage content,
recheck source/destination identity and preconditions, publish, then report a
new version. Preserve concurrent typing in the editor while a snapshot saves.

The current recheck-plus-rename is not atomic compare-and-swap against arbitrary
external writers. T-102/T-104 must state the actual guarantee and test the race
window. Never claim a server lock prevents a shell, agent tool or another
program from writing. Refuse detected stale writes; preserve all editor text.
Explicit overwrite is a new user decision against a refreshed baseline, not a
retry flag quietly appended to a failed request.

Running sessions can receive bounded file-change evidence at a defined context
boundary. The durable filesystem outcome must not depend on acquiring session
control or successfully appending every affected session journal. Existing
in-flight model context is not changed retroactively. Use the next context
refresh/turn semantics explicitly and avoid injecting arbitrary file contents.

## Mutation evidence, durability and retries

An operation ID is bound to the server-owner authority domain, origin, operation
and request digest. Changed-payload reuse is rejected. Repeating an ID returns
known evidence or an explicit unknown state; it never blindly executes an
unresolved intent again. Publication followed by a crash can remain unknown
after another writer changes the file. Reconciliation or explicit abandonment
is required before a fresh user-directed attempt.

Use server-issued intent IDs with a validated validity epoch/expiry. Register
intent durably before effects; an unknown/unissued ID cannot execute a mutation.
Reject expired IDs even after detailed records are evicted, rather than treating
them as fresh requests. T-102 freezes the bounded token/record scheme and tests
restart, credential rotation and expiry. Do not build distributed transactions
or retain unbounded tombstones. Expired status is unknown, not proof of no effect.

Separate validation/staging from publication. Record enough operation intent
and outcome evidence to reconcile after crash or a lost response. Define the
boundary between committed filesystem effects, durable operation evidence and
optional session attribution. Do not report rollback unless the effect was
actually rolled back. `saved_uncertain` remains compatible and actionable.

For delete/rename/create, require identity/existence preconditions in addition
to an ID. A reused pathname can name another object after reconnect. A recursive
operation freezes or explicitly describes its traversal/race policy, reports
partial outcomes, and does not continue outside confirmed scope.

Cross-machine move is never a single atomic operation. Copy/verify destination
first; deletion is a separate confirmed step. Cancellation and partial failure
leave identifiable source/destination state and reconciliation actions.
No remote mutation is retried automatically because a progress timer expired.

## Metadata and content guarantees

Preserve ordinary executable mode where supported. Detect hard links and
platform metadata whose semantics differ under atomic replacement. Before
rollout, prove preservation or refuse that save mode with a precise reason;
do not silently lose ACLs, xattrs, ownership or hard-link relationships.
Negotiated capabilities can explicitly omit operations not yet implemented.

Bound request bodies, text decoding, directory pages, search results, transfer
chunks, concurrent operations and operation history. Large directories and
transfers must not allocate their entire contents on the UI thread. Symlinks,
binary files and unsupported encodings still appear as truthful entries.

## Permanent-delete UX and API boundary

Confirmation shows machine, full target, object type, recursive scope and
permanence. A batch shows the selected inventory and bounded partial results.
Do not silently broaden "delete file" into recursive deletion. Dirty open
buffers get a keep/cancel/reconcile choice before destructive actions. A path
change between confirmation and execution triggers a conflict, not deletion of
the replacement object. Confirmation is not a reusable broad authorization.

## Compatibility and migration

1. Add negotiated capabilities and typed client support with old-server fallback.
1. Implement machine authority and the transaction engine behind new routes.
1. Adapt session/skill writes to the engine while retaining wire compatibility
   and explicit origin/session attribution. Remove busy/control coupling only
   when the new human-operation contract is established.
1. Migrate the viewer to independent file origins/surfaces.
1. Enable management/scale capabilities only as each operation passes its gates.
1. Update the public HTTP route reference and client docs for actual behavior.

A mixed-version fleet must show disabled/unsupported operations honestly.
Discovery or successful authentication alone does not prove write capability.
