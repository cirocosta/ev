# Machine lifecycle library

`ev-machine` is an embedding library for prepared Firecracker workers. It has no
CLI command, server route, guest ev service, network enrollment, or sandbox
integration. The lifecycle owner always reports `fenced: true` and never writes
Ready. Firecracker accepting `InstanceStart` does not establish guest readiness.

The concrete runtime requires Linux x86_64, Firecracker **1.17.0**, and usable
KVM. Other hosts receive `runtime::Error::Unsupported` from runtime operations.
Recipes and machine events have portable pure codecs. Journals support Unix;
asset preparation and the concrete launch owner are Linux implementations.

## Ownership and durable order

Machine logs are separate from session logs. `ev_protocol::machine::State` is
immutable authority reconstructed by strict event admission. A prospective fold
authorizes no effect until its append has synced. Read-only journal status does
not lock, create files, repair a torn tail, download assets, or launch a process.
Recorded readiness and process identities are history, not current liveness.

Conceptual ordering, not a timing measurement:

```mermaid
flowchart LR
    Request[Lifecycle request] --> Owner[Single owner]
    Owner --> Journal[Validate, append and sync]
    Journal --> Publish[Publish durable fold]
    Publish --> Effect[Launch or terminate]
    Effect --> Owner
```

`cluster::Supervisor` has a 16-command queue, one outstanding append, and one
lifecycle effect. A dedicated journal thread owns physical writes. Hashing,
startup, process observation, and joins execute outside command handling, so
status remains responsive while sync is blocked. Completions carry operation,
generation, and private work tokens; stale runtime results are fenced and closed.

`start(operation, previous_generation)` returns after durable Start intent, not
boot completion. `stop(Stop)` returns after durable Stop intent, before forced
teardown completes. Observe `status().recorded` for completion. Reuse the exact
operation and generation when checking an uncertain acceptance. A different
operation is not a retry. Dropping a caller future never cancels accepted work.

Normal stop syncs intent before canceling startup or killing a child. Forced
stops are recorded as unclean, even if the process exits successfully. Failed
persistence fences further authority. In particular, failed Started publication
retains the owned runtime until explicit close. Emergency `close()` can kill and
reap that directly owned child, but cannot claim unsupported durable completion
or authorize disk reuse. Optional diagnostic capacity cannot consume stop reserve;
uncertain diagnostic writes still fence the owner.

Call `close().await` while the Tokio executor is running, with I/O and time
drivers enabled. The last public handle
also requests close, leaving the background owner responsible for cleanup.
Constructor calls outside Tokio return an error before starting workers. Runtime
reaping uses a dedicated OS thread, independent of executor shutdown; Drop only
requests cleanup and does not perform asynchronous joins. Executor loss is not a
promise of durable lifecycle completion: reconcile the journal before reuse.

## Prepare an allocation

The embedding application owns preparation. No backend method repairs missing
storage. Use private, same-user directories with operator-controlled ancestors;
exclude concurrent renames by cooperating same-UID code. These checks are not
protection against a malicious host process running as the same UID.

1. Prepare verified Firecracker, kernel, and the exact guest root image.
2. Open an existing private cache with `cluster::Assets::open`. Use `import` for
   an opened local regular file, or `download` for pinned HTTPS bytes. Both return
   the verified, rewound descriptor. Retain the source handles until preparation
   completes; imports leave their offsets unchanged.
3. Publish a `cluster::image::Recipe` through `image::Recipes`. Its canonical
   newline-terminated encoding names schema/platform, boot API, Firecracker
   version, SHA-256/size identities, and exact guest build/API. Publication never
   replaces another winner. Corrupt winners remain retained errors, not repairs.
4. Prepare this existing layout. Every directory must be owned and mode 0700:

   ```text
   STATE/images/RECIPE_SHA256
   STATE/assets/CONTENT_SHA256
   STATE/machines/MACHINE_ID/root.ext4
   STATE/machines/MACHINE_ID/data.ext4
   STATE/machines/MACHINE_ID/logs/
   RUNTIME/machines/
   ```

5. Exclusively create a `cluster::journal::Journal` with Create intent before
   publishing machine effects. Record Storage with the actual device/inode/size
   of both distinct prepared disks. Use private, single-link regular files.
6. Open `cluster::Launch::open(STATE, RUNTIME, MACHINE_ID)`, then transfer it and
   the journal to `cluster::Supervisor::new` inside Tokio. Only Prepared or
   Stopped replay is accepted. Use separate conservative recovery for unresolved
   Starting, Running, LocalReady, or Stopping records.

The launch adapter binds each incarnation to recorded machine/store/image,
resources, guest build/API, storage identities, paths, runtime directory, and
private exclusive log. It rechecks retained directories, asset content, and the
actual locked disk descriptors at the launch boundary. A missing or replaced
prepared disk is never recreated. Dirty disks are compared by identity, not
rehashed against the original immutable root recipe.

The [live integration tests](../crates/ev-machine/tests/live_linux.rs) provide
complete preparation and public API examples without requiring a product CLI.

## Asset policy and limits

Content identities use lowercase SHA-256 and an exact size between 1 byte and
64 GiB. Recipes are at most 4 KiB and must roundtrip byte-for-byte; duplicate or
unknown fields, trailing JSON, and noncanonical encoding are rejected.

Cache entries are private owned single-link regular files with mode 0500. Reads
verify the same descriptor returned to the caller, without repair or network
activity. Import/download uses a retained directory, cancelable cross-process
flock, exclusive staging, file sync, no-replacement publication, winner
verification, and directory sync. Lock files remain linked so all processes use
the same inode. Returned handles prevent pathname substitution, not same-UID
in-place mutation. Stages from abrupt process death are retained; no automatic GC
or cleanup authority is implied.

Downloads require credential-free HTTPS without a fragment, a two-minute request
budget, exact bytes and digest, and explicit cancellation. Redirects are bounded
to four follows on the original authority, with one exception: `github.com` may
redirect to `release-assets.githubusercontent.com` on HTTPS port 443. Diagnostics
omit source URLs and response bodies. Reads stop at the pinned size plus at most
one detection byte for local inputs; oversized network chunks are rejected before
writing. Caller wait cancellation does not abandon a stage-owning worker.

## Concrete runtime and recovery

`runtime::Runtime::start(Config, CancellationToken)` is the lower-level prepared
file path API. Start downloads nothing, creates no disks, and changes no host
networking. It exclusively creates the caller-recorded incarnation directory and
refuses any existing directory. Logs must be regular files, not blocking pipes.

Prepared launch pins executable and kernel handles. `command-fds` maps the same
locked disk descriptions to descriptors 3 and 4, kernel to 5, and executable to
6. Exec uses `/proc/self/fd/6` after child-only mappings; the original executable
path remains argv[0]. The parent never clears CLOEXEC globally and never explicitly
unlocks descriptions inherited by a live child. Supervisor death therefore does
not release the child's writer locks.

API startup has a ten-second budget, two-second individual requests, bounded
64 KiB responses, no redirects, and a fresh-instance/version/ID check before
configuration. Any startup failure kills and reaps its child. `wait()` reports the
actual reaped exit; `close()` also removes only known socket endpoints and uses
nonrecursive directory removal. Unknown entries or replaced directories remain
errors and are retained.

`Runtime::dial` sets up vsock within two seconds. The exact bounded `OK PORT`
acknowledgement names the assigned host port. Following guest bytes are left
unread. Once connected, the caller owns framing and deadlines; canceling the
setup token no longer closes the stream. Do not use host write-half-close to
frame requests: Firecracker maps host EOF to full guest connection shutdown.

`runtime::observe_process` is observation only. `terminate_orphan` requires
independently recorded boot/start/executable identity plus exact incarnation
arguments, cwd, disk identities, and inherited writable whole-file flock evidence.
A still-live pidfd fences observations before signaling, and confirms death after
SIGKILL. Wrong or inaccessible evidence never authorizes signaling. Success is
not parent reaping, endpoint deletion, or permission to reuse disks; verify those
separately. There is no automatic orphan adoption or journal reconciliation.

See [Rust runtime verification](experiments/microvm-runtime.md) for opt-in live
commands, observed assertions, and remaining gates.
