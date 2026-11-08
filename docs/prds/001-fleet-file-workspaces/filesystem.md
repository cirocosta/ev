# Fleet file workspaces: filesystem contract

This companion to the [Fleet file workspaces](../001-fleet-file-workspaces.md)
product requirements document (PRD) proposes a filesystem contract that is
not shipped: authenticated file access without a session. A session is one
unit of agent work that the ev server owns.

The viewer, ev's macOS desktop app, uses a session for its
[file editor](../../ev-view/documents.md#the-file-editor) reads and saves.
A save can fail because that session is archived even when the file is
writable. The proposal lets you browse files the server's operating system
(OS) account can reach and edit supported text without a session.

Read [Requirements](requests.md) first and
[HTTP API routes](../../http-api-routes.md) for existing endpoints.
Task [T-102](core-tasks.md) defines filesystem authority, schemas, and
guarantees. It must specify request and response formats, limits, and routes
before enabling new routes that change files. T-numbers name tasks in
[Core tasks](core-tasks.md) and [Management tasks](management-tasks.md).

## Current behavior

The proposal builds on these routes and checks. A client calls the server API.

- `table` in [routes.rs](../../../crates/ev-server/src/routes.rs) registers
  session and skill text, directory, Git status, and image routes. A skill
  is a directory containing a `SKILL.md` that a session can load.
- [Reach the server](../../http-api.md#reach-the-server) explains trusted
  Unix-socket, bearer-token, and owner-device authentication.
- `Session::read_file`, `Session::skill_root`, and `Session::save_file_at` in
  [ev-session/src/files.rs](../../../crates/ev-session/src/files.rs) provide
  text access. The captured skill catalog is the list of skills recorded
  in session state. Text must be regular UTF-8 without NUL and, on Unix,
  without setuid, setgid, or sticky bits. Editor saves refuse session
  journals, the server's append-only, durable records of session events.
- A pod is the isolated place for a pod session's core tools. A host session
  has no pod; its core tools run on the server's host under the server account.
  For pod-session saves, `Session::save_file` in
  [ev-session/src/files.rs](../../../crates/ev-session/src/files.rs) returns
  409 `conflict` before archive; archived sessions refuse every save.
- Human saves, made by a person in the editor, run during a turn (from
  model input through final reply) without pausing or interrupting it.
  `Session::action` in [lib.rs](../../../crates/ev-session/src/lib.rs) checks
  archive state, control, and managed workspace readiness. A managed
  workspace is the Git checkout ev provisions from a Git
  [input](../../sessions.md#inputs), a named source copied into the session's
  working directory. The controller is the client with exclusive session
  control. A concurrent save in the same session gets 409 `conflict`.
- `coordinate` in
  [coordination.rs](../../../crates/ev-tools/src/files/coordination.rs)
  serializes writes from ev's file tools and editor saves to the same
  resolved target within the server process. Shell commands and other
  programs do not take part.
- `Session::replace_file_at` and `file_version` in
  [ev-session/src/files.rs](../../../crates/ev-session/src/files.rs)
  implement versioned saves: stage text, preserve ordinary permissions,
  recheck its version, rename the temporary file, and journal `file.edit`.
  Versions hash size and content with SHA-256, plus device, inode, and
  modification time on Unix. Failed version confirmation, journaling, or
  directory sync returns `saved_uncertain`: replacement occurred but
  confirmation or durability failed. Reload before retrying.
- `list`, `all`, `directory`, and `image` in
  [ev-server/src/files.rs](../../../crates/ev-server/src/files.rs) implement
  browsing and image reads. Directory listings keep only directories and
  regular files and omit `.git`. The Git-backed `all` picker uses
  `git ls-files`, can list symlinks, and excludes ignored untracked paths.
  Directory responses return at most 2000 entries; `all` returns at most
  50,000 paths. Both include a `truncated` flag. Encountering a non-UTF-8 name
  aborts the whole request with 400 `invalid`, not a partial response.
  If Git listing fails, `all` walks directories, skipping hidden ones and
  `node_modules`; it sets `truncated` above directory depth 64 (root depth 0).
- `Client::save_file` and `Client::save_skill_file` in
  [file.rs](../../../crates/ev-client/src/file.rs) do not retry saves
  automatically. The client has no general filesystem mutation interface.

| Route family | Path base | Absolute paths, `..`, `.git` | Content size ceiling |
| --- | --- | --- | --- |
| Host-session text read and save (no pod) | Any path the server account can reach; relative paths use the session's working directory | Allowed | 1 MiB |
| Pod-session text read | The session's working directory | Refused | 1 MiB |
| Skill text read and save | Directories of skills in the captured catalog | Refused | 1 MiB |
| Session directory listing and image | The session's working directory | Refused; no links followed below it | Images: 8 MiB |

## Authority and identity

A machine is a reachable host running a server. Its proposed file authority
is the server's OS account; supported operations cannot exceed that account's
permissions. A connection to machine A never resolves paths on machine B or
the viewer's disk. The viewer's file explorer uses its initial working
directory for navigation, not as an authorization sandbox.

A filesystem origin identifies a stable server and namespace: machine files,
session files, or captured skill files. Machine access must not depend on
session execution or control. Existing session and skill file routes keep
their identity and lifecycle checks. Pod paths belong to another authority;
never resolve them on the host by accident.

A resource reference is a server-issued file handle binding namespace,
resolved identity (such as device and inode), and a lossless path. Authenticate
and revalidate policy on every request; handles are not authorization.
Endpoint addresses and client IDs are not durable identity. Reconnection
replaces transport, not a dirty document's origin (dirty means unsaved edits).

Drafts are unsaved edits the viewer holds only in memory. [T-103](core-tasks.md)
proposes persistence for restart recovery. Before storage, specify a
versioned key: server installation and OS-account identity, origin
namespace, and resolved resource and path identity. Map session and skill
origins onto it, including alias collisions. Aliases are different paths
to one file via symlinks, hard links, or `..`. Each file gets one mutable
document model in the proposal. Duplicate opens focus an existing view;
explicit splits share buffer and undo with independent selection and scroll.
Keep all drafts resolving to one file; reconcile, never choose by timestamp.

The server exposes `owner_domain`, the installation and OS-account identity.
[Owner identity](../../http-api.md#owner-identity) explains persistence and
transport. T-102 must bind resource references, draft recovery keys, and
[operation records](#mutation-evidence-durability-and-retries) to this domain.
Admitted clients share records. `X-Ev-Client` is a client's label for itself,
not authority or per-device isolation.

The server lists supported operations and limits in authenticated capabilities.
Approvals (a person's yes or no on one model tool call) stay unchanged.
The proposal does not isolate files from other programs under that OS account.

## Proposed API families

The additive `/v1/fs/...` routes are proposed, not registered. T-102 must
review them. Existing session and skill routes retain wire compatibility;
adapting them to session-independent transactions is also proposed.

| Surface | Contract |
| --- | --- |
| capabilities | Supported operations, lossless path encodings, bounds, metadata and link guarantees, and reasons for read or write restrictions |
| resolve and stat | Explicit origin and path, object type, identity, version, permissions, size, and link facts |
| entries | Complete paginated listing, stable cursor rules, and explicit invalidation |
| content | Bounded text or range reads with a version for the returned representation |
| mutations | Typed requests with an operation ID and preconditions |
| operations | Issue and durably register an operation ID before a mutation; query its known, expired, or unknown outcome by ID, never inferred failure |
| transfers | Bounded binary upload, download, and cross-origin copy jobs with progress, cancellation, and reconciliation |
| search | Bounded filename and content search with scope, continuation, and partial-result facts |
| changes | Bounded invalidation stream with a reconnect token and overflow or rescan indication |
| metadata and links | Negotiated mode, timestamp, link, and platform-metadata operations |

Responses carry origin, resource, path, version, relevant operation ID,
completeness, continuation, and capability restrictions. Proposed codes,
not English prose, identify errors: `not_found`, `not_regular`, `denied`,
`unsupported`, `too_large`, `invalid_path`, `conflict`, `replaced_root`,
`offline`, `partial`, `cancelled`, and `unknown_outcome`. T-102 freezes them.

## Operation matrix and rollout

| Operation | First supported contract | Extension or limit |
| --- | --- | --- |
| stat, lstat, and resolve | Type, resource identity, version, and advisory capabilities | Lossless platform paths and metadata facts |
| list | Complete pages with explicit hidden and ignored filters | Watch-backed invalidation, never silent picker omissions |
| text read | Bounded UTF-8 read returning loaded file content (the editor baseline) and a version, independent of Git | Range or paged preview with negotiated limits |
| create text | Create-only, existing parent, no overwrite | Templates, empty files, and explicit intermediate-directory creation |
| replace text | Existing-file version precondition and atomic publication where supported | Negotiated metadata and hard-link behavior |
| patch | Versioned server-validated edits producing one atomic text replacement | No unversioned search and replace against a moving target |
| mkdir | Create-only with an explicit parents flag and a result per created directory | Reconciliation instead of blind retry |
| rename and move | Same-origin no-clobber default, with source and destination preconditions | Cross-filesystem movement requires copy and separate source deletion |
| copy | Explicit destination and overwrite policy, recursive limits, and progress | Cross-machine transfer uses separate source and destination authorities |
| delete | Permanent, exact target and version, confirmed recursive scope | Bounded batch partial results, no trash or silent fallback |
| filename and content search | Explicit root, inclusion, exclusion, hidden-entry and link policies, limits, and continuation | Cancellation and bounded incremental results |
| binary and large files | Stream or range download and staged upload with bounded memory | Resume only against identified content and operation status |
| symlinks | lstat and readlink, with an explicit follow or operate-on-link choice | Link creation and updates require server-side path-race policy |
| permissions and metadata | Ordinary modes and timestamps where the OS permits | Richer preservation or explicit refusal |
| change feed | Cache invalidation, bounded subscriptions, and rescan on overflow | No guarantee of observing every intermediate write or authorizing mutations |

Entry types, links, lossless names, metadata detection, and hard-link
detection are core [T-105](core-tasks.md) gates. Listings must represent every
supported entry or report a limitation. [T-204](management-tasks.md) and
[T-205](management-tasks.md) add operations; they do not defer these safeguards.

## Paths and filesystem semantics

- Keep the caller's path text separate from its server-resolved identity.
- Proposed `ev view <file>` captures the CLI's working directory before the
  viewer detaches. Remote relative paths require a remote working directory.
- Traverse validated descriptors or handles and verify the object at use.
  Account-wide access does not justify unsafe string-prefix checks.
- Resolve links on the server, report link and target facts, and make the
  mutation target explicit. Test link swaps and replaced parent directories.
- Preserve case and Unicode spelling. Do not merge distinct names through
  normalization. Negotiate lossless encoding for Unix non-UTF-8 names;
  UTF-8-only clients must refuse them rather than replace bytes.
- Proposed machine file routes can reach `.git`, like host-session saves.
  They use OS permissions and confirmation for destructive actions, not the
  `.git` refusal of existing session directory and image routes.
- Keep managed workspace readiness and removal checks and pod ownership.
  Different paths must not bypass lifecycle refusals in those namespaces.
- Check root removal, replacement, and mount changes before reusing references.

## Immediate saves and concurrent writers

A proposed session-independent transaction for human saves drops archive
and control checks without claiming, pausing, or interrupting a session.
Extract the transaction rather than bypassing a check in session-owned code.

Keep the loaded baseline and its version. Validate content and supported
metadata, serialize ev's own writes per resource, stage content,
recheck source and destination identity and preconditions, publish, and
return the new version. Preserve typing while a snapshot saves.

The version recheck followed by rename is not atomic compare-and-swap
against external writers. T-102 and [T-104](core-tasks.md) must specify the
guarantee and test that race. Refuse detected stale writes and preserve
editor text. Explicit overwrite requires a new decision against a refreshed
baseline, not a retry flag attached to a failed request.

Running sessions may receive bounded change evidence at a defined context
boundary. A durable filesystem outcome must not depend on session control
or on appending to the journal of every affected session. Define visibility
at the next context refresh or turn; do not change in-flight model input
retroactively or inject arbitrary file contents.

## Mutation evidence, durability, and retries

Before mutating, request an operation ID from the server, bound to owner
domain, origin, operation, and request digest, with expiry and an epoch that
changes when older records cannot be trusted. Register it durably before
effects; reject changed-payload reuse and unknown or unissued IDs.

Registration creates a not-started record. Only the first request that
atomically and durably marks it started may execute effects. Subsequent
requests query evidence without restarting execution.

```mermaid
stateDiagram-v2
  state "Not started" as NotStarted
  [*] --> NotStarted: register ID
  NotStarted --> Started: first request atomically marks started
  Started --> Known: preconditions fail, refused
  Started --> Known: effect published and recorded
  Started --> Unknown: crash or evidence failure
  Unknown --> Known: reconcile
  Unknown --> [*]: abandon
  NotStarted --> Expired: expiry
  Known --> Expired: expiry
  Unknown --> Expired: expiry
```

Repeating an ID returns known evidence or an explicit unknown state. A
crash after publication can leave the outcome unknown if another writer
changes the file. Require reconciliation or explicit abandonment before a
fresh user-directed attempt.

Reject expired IDs even after detailed records are evicted. T-102 freezes
the bounded ID and record scheme and tests restart, credential rotation,
and expiry. Do not require distributed transactions or keep a record of
every expired ID forever. Expired status is unknown, not proof of no effect.

Retain intent and outcome evidence for crashes and lost responses. Distinguish
filesystem effects, durable operation records, and optional session attribution.
Claim rollback only if it occurred; keep `saved_uncertain` actionable.

Delete, rename, and create need an operation ID plus identity and existence
preconditions for each source and destination. Path reuse can name another
object. Specify recursive traversal and race policy, report partial outcomes,
and stay within confirmed scope.

Cross-machine move is not atomic. Copy and verify the destination first;
source deletion is a separate confirmed step. Cancellation and partial
failure leave identifiable source and destination state with reconciliation
actions. A progress timeout must not trigger an automatic mutation retry.

## Metadata and content guarantees

Preserve ordinary executable modes where supported. Detect hard links and
metadata affected by atomic replacement. Before rollout, prove preservation
or refuse the save mode with a precise reason. Never silently lose access
control lists, extended attributes, ownership, or hard-link relationships.

Bound bodies, decoded text, directory pages, search results, transfer chunks,
concurrency, and operation records. Never allocate whole large directories
or transfers on the viewer's main thread. Show symlinks, binary files, and
unsupported encodings truthfully. Represent devices, sockets, and named pipes,
but refuse unsupported content operations without blocking on device reads.
Binary download is not text editing. Privileged ownership APIs are out of scope.

## Permanent deletion and confirmation

Confirmation identifies machine, full target, object type, recursive scope,
and permanence. Batches show the selected inventory and bounded partial
results. Never broaden file deletion into recursive deletion. Offer to
keep, cancel, or reconcile dirty buffers before destructive actions. A path
change after confirmation causes a conflict, not deletion of a replacement
object. Confirmation is not reusable broad authorization.

## Compatibility and migration

1. Add negotiated capabilities, typed clients, and old-server fallback.
2. Implement machine authority and session-independent transactions.
3. Adapt session and skill writes with wire compatibility and origin and
   session attribution once the human-operation contract is established.
4. Migrate the viewer to independent file origins and surfaces.
5. Gate management and scale operations on [Verification](verification.md).
6. Document implemented behavior in the public route and client references.

When connected machines run different ev versions, show unavailable
operations honestly. Discovery and authentication do not prove write capability.
