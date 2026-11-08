# Volumes

A volume is a directory tree that the ev server owns and names with an ID,
the volume handle. A session is one unit of agent work. Starting one from
the command-line interface (CLI) with `--input`, `--pod`, or `--on POOL`
creates a volume session. The server prepares its working directory, the
session volume. Plain `ev` and `--cwd` use existing directories and create
no volume. The server keeps a session volume after you archive its session
and removes it when you delete the session with `ev sessions delete`.
Until then, it is the session's output: you can copy its files into another
session, export them as a tar archive, or pull them to another machine.
Read [Sessions](sessions.md) first for command-line use.

## Mental model

A pod is the isolated place where a pod session's file and shell tools
run (see [Pods](remote.md#pods)). `--on POOL` selects a compute pool, a named
pod configuration in settings (see [Compute pools](remote.md#compute-pools)).

An input is a named source of files that the server copies into the
session volume. Each input to a new session gets its own subdirectory
named after it. For a Git input, the server resolves a commit and prepares
a version volume, a cached checkout of that commit. It copies the checkout
into the session volume. A volume input copies an existing volume or one
of its subdirectories. A server-directory input copies straight from a
directory on the server, without an intermediate source volume.

The server fills a new session volume in a staging area, then publishes
it, making the completed volume visible as the session's working directory.
See [Preparation and publication](#preparation-and-publication).

```mermaid
flowchart LR
    G["Git input"] -->|prepares checkout| V["Version volume"]
    V -->|copies checkout| S["Staged session volume"]
    E["Existing volume"] -->|copies all or a subdirectory| S
    D["Server directory"] -->|copies files directly| S
    S -->|syncs and publishes| W["Session working directory"]
```

Labels are key-value metadata that record where a volume came from. A
session volume carries `session=<id>`; transferred volumes carry an
`origin` label.

A session owns a volume when the volume's `session` label names it. A
session works in a volume when its working directory is inside it, for
example one started with `--cwd` pointing there. Each volume a session
copies from is a source volume. Before copying or exporting it, settle it:
archive every session that owns or works in it with `ev close ID`.
Archiving a pod session also copies the pod's working directory back into
the volume (copy-back). If copy-back is still pending, run `ev close ID`
again. See [Archive and delete](sessions.md#archive-and-delete) for pod
cleanup options.

Choose sources using [Inputs](sessions.md#inputs). For the `ev volumes`
subcommands and their in-use refusals, read [Volumes](sessions.md#volumes)
in Sessions.

## Preparation and publication

The volume store, in the `ev-store` crate, keeps volumes under
`$EV_STATE/volumes/`. The server's state directory, `$EV_STATE`, defaults to
`~/.local/state/ev` (`Paths::find` in
[paths.rs](../crates/ev-cli/src/paths.rs)). A session volume's published
`live/<handle>/data/` directory is its working directory on the server.

The store builds each volume under `init/<handle>/data/`. Publication writes
its metadata, flushes the staged data, renames `init/<handle>` to
`live/<handle>`, and syncs both parent directories. Readers of the live
store do not see a partially prepared volume. On Linux, flushing uses
`syncfs`; on macOS, it syncs files and directories in child-before-parent
order. If preparation fails or is abandoned before publication, the store
tries to remove the staged directory.

The server journals resolved inputs in the session's journal, its
append-only, durable record. It then fills the volume and journals that it
is ready; the session cannot execute before then.
`POST /v1/volume-sessions` creates a volume session. Sending it again with
the same session ID, inputs, pod request, and `project_id` resumes
preparation. From the CLI, rerun the same command with `--id ID`. The server
finishes what is missing without following a newer commit or resetting a
ready volume. `fill` in
[ev-session/volumes.rs](../crates/ev-session/src/volumes.rs) composes the
inputs; `Staged::publish` in
[volume.rs](../crates/ev-store/src/volume.rs) publishes the result.

When a volume input's source is not settled, the route reports the refusal
in a preparation stream: a streamed response with progress frames followed by a
result or error frame (see [Streams](http-api.md#streams)). Its error frame
has code `conflict` and arrives after the HTTP 200 response starts.
`check_settled` in
[ev-session/volumes.rs](../crates/ev-session/src/volumes.rs) enforces these
checks; `prepared` in [stream.rs](../crates/ev-server/src/stream.rs) sends
preparation errors as frames.

## Local copying

Local copying fills a staged session volume on the server's own machine
from a version volume, a volume input, or a server directory.
[Transfer between servers](#transfer-between-servers) uses archives instead.

One thread walks the source, creates directories and symbolic links
(symlinks), and queues regular files for copy threads. The pool uses the
smaller of available parallelism and 4 threads. On Linux, the ceiling is
2 threads when the destination's parent is on Btrfs. With 1 thread, the
traversal thread copies files itself. The queue holds at most 2 paths per
copy thread; regular-file descriptors and copy buffers scale with the
thread count, not the tree size.

Copy threads drain queued paths after a failure and join before the store
cleans up the staged volume or releases the shared lock that keeps the
source volume from being deleted during the copy. Cancellation stops
queued work between files; a blocking file copy already in progress may
finish first. These rules live in `Copier::tree` in
[volume.rs](../crates/ev-store/src/volume.rs).

Copying includes these filtering and metadata rules:

- Server-directory inputs leave out paths reported by
  `git ls-files --others --ignored --exclude-standard --directory` in the
  source directory. Nothing is skipped for Git ignores outside a checkout
  or when Git fails.
- Traversal silently skips sockets, named pipes (first-in, first-out
  special files, or FIFOs), and devices. A regular file that becomes a
  symlink or special file before it is opened fails the copy. The open does
  not follow symlinks or block waiting for a FIFO writer.
- Symlinks are recreated with their literal targets. A copied link can
  still point outside the working directory.
- Regular files take the source's permission bits and modification time.
  Directories take the source's permission bits plus owner read, write,
  and execute access. Directory modes are finalized after file work ends;
  local copying does not explicitly restore directory modification times.

The copier can use a reflink, a filesystem clone that shares file data
until either copy changes. Regular-file copies remain independent of their
sources, whether cloned or byte-copied. Cloning probes the actual operation
rather than assuming support from a filesystem name:

- macOS tries `fclonefileat` for regular files of at least 1 MiB with no
  filesystem flags or extended attributes. It clones from the open source
  descriptor without copying ownership or access control lists (ACLs).
  Other files use byte copying.
- Linux tries `FICLONE` in each copy thread. After a clone failure, that
  thread uses `io::copy` and stops trying clones for subsequent files.
- Existing destinations are not removed or truncated to make fallback
  succeed.

`GET /v1/volumes/{handle}` returns `copy_mode`; the `ev volumes` listing
prints the same value. It describes local copying performed during
preparation, not ongoing writes or transfer throughput:

| Value | Meaning |
| --- | --- |
| `reflink` | Every locally copied regular file was cloned, with at least one file cloned. |
| `copy` | At least one regular file used byte copying, even if others were cloned. |
| `none` | No regular file passed through the local copier. Uploads and pulls also report this value. |

`Copier::result` in [volume.rs](../crates/ev-store/src/volume.rs) records the
mode, and `describe` in
[ev-server/volumes.rs](../crates/ev-server/src/volumes.rs) exposes it.

## Transfer between servers

You can move files to another server by exporting a volume and uploading
the archive there, or by asking the destination server to pull the volume
from the source. A client, such as the CLI, sends the request; for a pull,
the destination server contacts the source server itself.

Transfers carry uncompressed tar bytes followed by ev's end marker,
`ev-archive-end\n`. They copy files only. They do not use Git's fetch
protocol, keep a live mount, or keep the two copies in sync afterward. A
plain tar archive without that marker is not a complete ev volume archive.
See [Reach the server](http-api.md#reach-the-server) for access setup and
[HTTP API routes](http-api-routes.md) for the route reference.

| Route | Purpose and constraints |
| --- | --- |
| `GET /v1/volumes/{handle}/archive` | Export a settled volume as an archive stream; returns 409 `conflict` while the volume is not settled. |
| `PUT /v1/volumes/{handle}` | Upload an archive, with a 16 GiB ceiling and a 60 s idle timeout. |
| `POST /v1/volumes/pull` | Pull the handle in `volume` from `machine`, a name from the destination server's [Machines](remote.md#machines) list or a saved server profile. Requires `local` access; preparation has a 1 h deadline. |

```mermaid
sequenceDiagram
    participant C as Client
    participant D as Destination server
    participant S as Source server
    C->>D: POST /v1/volumes/pull
    D->>S: GET /v1/volumes/{handle}
    D->>S: GET /v1/volumes/{handle}/archive
    S-->>D: tar stream and end marker
    D->>D: import, check links, publish
    D-->>C: result or error frame
```

The pull route's `local` access rule requires the trusted Unix socket and
a nonempty `X-Ev-Client` header. Network callers receive 403 `forbidden`. A
pull uses the destination server's credentials to contact the source. The
handlers are in
[ev-server/volumes.rs](../crates/ev-server/src/volumes.rs).

The CLI uploads your current directory, minus what Git ignores, when it
starts a pod session without inputs on a server that cannot see that
directory. It uses the session ID as the upload handle. Once the session
holds its own copy, the CLI attempts to remove the temporary upload. See
`send` in [ev-cli/volumes.rs](../crates/ev-cli/src/volumes.rs).

Export uses one producer with 4 queued chunks of at most 256 KiB each. A
slower consumer blocks the producer instead of buffering a whole volume.
An export fails if a file ends before its recorded size or its final size
differs from its size when opened. This check does not detect every
concurrent edit or make the export an application snapshot.

## Archive contents and links

Import extracts entries in archive order and checks each entry's type and
path as it goes. It checks symlink targets only after the whole archive and
its end marker arrive.

An import accepts only regular files, directories, and symlinks. Any other
entry type, including a hard-link entry, fails the import. It keeps file
content, permission bits, file modification times, empty directories, and
accepted symlinks. It drops ownership, extended attributes, and setuid,
setgid, and sticky bits. Directories also gain owner read, write, and
execute access.

Export rewrites absolute links that point inside the exported tree as
relative links, so they can resolve in the destination. Import checks that
entry paths stay inside the volume and checks symlink targets through
other links:

- An upload drops links that cannot be verified to stay inside the volume.
- A pull rejects the whole archive if any link cannot be verified to stay
  inside, with the error `volume archive links must stay inside the volume`.

The check treats a link target that needs more than 40 symlink hops to
resolve as unsafe, which also catches symlink loops.

`append_symlink` and `unpack` in
[volume.rs](../crates/ev-store/src/volume.rs) implement these rules.

## Failed transfers and retries

A failed export does not emit a valid end marker, and an incomplete import
cannot publish a new volume. Canceling a pull makes its next read fail, so
the import stops instead of retrying the read. Cancellation cannot
interrupt an already-blocked archive-body read; its idle timeout is 45 s.
Canceling a pull after its download finishes does not undo it: if the
import has already published, the volume stays.

After an uncertain response, repeat the same upload or pull with the same
handle. The server chooses the labels: an upload gets `origin=upload`, and
a pull gets the source's labels with `origin` set to the source machine. If
the handle is live with the same labels, the store returns that volume
without replacing its files or reading the new archive.

Different labels, for example a pull into a handle that was first uploaded,
fail with `volume handle belongs to a different spec`. An upload returns
this as 409 `conflict`; a pull returns it as an error frame with code
`conflict` in its preparation stream, not an HTTP error status.

A retried pull still contacts the source and requests an export before the
destination checks its live handle. The source must remain reachable and
exportable even if the destination already holds the volume. `Volumes::stage`
in [volume.rs](../crates/ev-store/src/volume.rs) checks labels; `pull` in
[ev-server/volumes.rs](../crates/ev-server/src/volumes.rs) performs the source
requests.

## Measure copy and transfer preparation

Install the [build prerequisites](../README.md#build-and-install), then run
these ignored benchmarks from the repository root without competing work:

```sh
cargo test -p ev-store --release volume_copy_benchmark -- --ignored --nocapture
cargo test -p ev-store --release volume_repository_benchmark -- --ignored --nocapture
cargo test -p ev-server --release --lib volume_transfer_benchmark -- --ignored --nocapture
```

Store benchmarks compare serial byte copying, serial cloning, and 2, 4,
and 8 copy threads. They report copy time and time until publication. See
[volume/perf.rs](../crates/ev-store/src/volume/perf.rs).

The loopback TCP benchmark uses production handlers to compare 0, 64 KiB,
256 KiB, and 1 MiB upload read-ahead at 1 or 4 concurrent transfers. Batch
totals include verification; individual upload and import timings exclude
it. Loopback does not establish cross-host throughput. See
[volumes/perf.rs](../crates/ev-server/src/volumes/perf.rs).

## Pitfalls and invariants

- A session volume is a private copy of files, not a process or credential
  sandbox. Tools can reach files and credentials outside it if their
  execution environment permits it. Local copying is not a general ACL- or
  extended-attribute-preserving filesystem clone.
- Copying a live server directory is not an application snapshot. Settle
  external writers yourself before copying data that needs consistency.
- Local copying and archive transfer apply different symlink policies.
  A link kept by a local copy can be dropped by an upload or reject a pull.
- Publication protects readers from partial preparation. It does not make
  a published session volume immutable.
