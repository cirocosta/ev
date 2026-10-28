# Raw volume preparation and transfer

Volume storage operates on filesystem trees, not Git repositories. Git acquisition
prepares a version volume; the store then copies its files like any other source.
A session's workspace is its own volume, with inputs in named subdirectories.
New inputs cannot occupy the root. Historical root layouts still replay and
resume under their original request identity, without relocation or reset.

```mermaid
flowchart LR
    G[Git acquisition] --> V[Prepared volume]
    D[Other filesystem data] --> V
    V -->|bounded file workers| W[Session workspace]
    V -->|raw tar stream| N[Another server]
    N --> I[Validate and stage]
    I --> P[Sync and publish]
```

## Local copying

The coordinator creates directories and symlinks. A scoped pool copies regular
files, with at most twice the worker count queued as paths. Open descriptors and
file-copy buffers stay worker-bounded. Workers drain queued paths after failure,
then join before staging cleanup or source-lock release. Cancellation stops
queued work between files; an active blocking file copy may finish first.

The worker count is bounded by available parallelism and four, or two on Linux
Btrfs destinations. Core count is not a throughput promise. The Btrfs limit
reflects contention in the small-filesystem experiment below, not a universal
hardware optimum. File cloning still probes the actual operation; filesystem
identity does not establish reflink support.

- macOS tries `fclonefileat` for regular files at least 1 MiB with no filesystem
  flags or extended attributes. It clones from the already-open source descriptor,
  does not copy source ownership or ACLs, and finishes mode/mtime through a
  read-only, no-follow descriptor. Other files use byte copying.
- Linux attempts FICLONE per worker, falling back to `io::copy` and disabling
  further clone attempts in that worker after a failure.
- Existing destinations are never removed or truncated for fallback. Sources
  must be regular files; no-follow/nonblocking opens also reject raced symlinks
  and special files rather than cloning a directory or waiting on a FIFO.

Regular-file modes and modification times retain the existing copy contract.
Directory modes retain owner access and are applied after file workers join;
directory mtimes are not explicitly restored by local copying. This is not a
general ACL/xattr-preserving filesystem clone. Source
volumes must be settled; copying a live host directory is not an application
snapshot. Private file copies are not process or credential sandboxes.

Publication still writes metadata, flushes data, renames staging into `live`,
and syncs both parent directories. Linux uses `syncfs`; macOS syncs every file
and directory in child-before-parent order. These boundaries were not weakened
to improve benchmark results.

## Portable server-to-server transfer

Export/import uses raw tar bytes plus ev's end marker, not Git fetch, bundles,
server commands, or repository negotiation. It preserves portable file content,
modes, mtimes, empty directories, and accepted symlinks under the archive policy.
There is no compression, live mount, or background synchronization.

One producer streams export through four queued chunks of at most 256 KiB.
Backpressure stops production when the consumer is slower. Archive validation and
extraction remain ordered. Upload read-ahead was measured but not selected: it
did not consistently improve complete readiness. Independent transfers can run
concurrently without buffering a whole volume in memory.

A canceled pull returns a terminal read error, not `Interrupted`, which standard
read loops can retry indefinitely. This does not interrupt an already-blocked
network read: its transport timeout still applies. Cancellation after download
is also not rollback of publication; retry the same handle after an uncertain
response. Uploads retain the 16 GiB limit and one-minute idle timeout. Failed
exports do not emit a valid end marker; incomplete imports cannot publish.

## Reproduce production-path measurements

Run from the repository root. These ignored tests use bounded temporary fixtures,
verify contents outside the timed copy/readiness phases, and remove their own
volumes. Do not run competing builds or benchmarks for comparable results.

```sh
cargo test -p ev-store --release volume_copy_benchmark -- --ignored --nocapture
cargo test -p ev-store --release volume_repository_benchmark -- --ignored --nocapture
cargo test -p ev-server --release --lib volume_transfer_benchmark -- --ignored --nocapture
```

The store benchmark compares serial byte copying, serial automatic cloning, and
2/4/8 workers. It reports copy and copy-plus-publication separately. The repository
fixture contains tracked regular files from the checkout, not `.git` history,
untracked work, or ignored build output. Fixture contents therefore vary by
revision. The HTTP benchmark uses actual loopback TCP and production handlers,
comparing bridge buffer sizes with one and four concurrent upload/export/import
roundtrips. Individual upload and pull timings exclude content verification;
batch totals include verification and must not be read as wire-only throughput.

### Observed macOS results

Base `04c281a66717d951a9937d007edcfb8fa443f9ec` plus this implementation,
Darwin arm64 25.6.0, APFS/internal SSD, 12 logical CPUs. Release store tests,
three interleaved repetitions, warm/uncontrolled caches and host activity.
Times are milliseconds, median [min, max]. No power-loss test was performed.

| Fixture | Serial byte-copy phase | Four-worker automatic copy phase |
| --- | ---: | ---: |
| 1,024 x 8 KiB | 130.322 [119.359, 146.695] | 92.959 [91.833, 95.923] |
| 32 x 1 MiB | 26.923 [25.616, 34.327] | 3.770 [3.539, 3.798] |
| 4 x 16 MiB | 45.426 [43.013, 51.508] | 0.738 [0.732, 0.754] |
| 1,109 tracked source files | 162.033 [156.277, 326.723] | 106.644 [104.632, 107.194] |

For the tracked-source fixture, copy-plus-publication medians were 280.720 ms
[278.285, 460.382] serial byte-copy and 226.432 ms [224.480, 233.165]
with four workers. Eight workers had a slower copy median of 150.112 ms.
This supports the bounded pool; it does not establish an optimum on every disk.
Synthetic medium/large fixtures used repeated payload bytes. Mixed trees report
`copy` if any file used bytes, so that label alone does not count cloned files.
Per-entry synchronization remains material and noisy; faster copy time is not
a proportional end-to-end session-start speedup. `/usr/bin/time -l` on the
compiled release test binary (excluding compilation) measured the complete
synthetic run at 0.13 s user / 6.33 s system CPU and 41.9 MiB maximum RSS;
the repository run used 0.15 s / 8.88 s and 10.1 MiB. These totals include
all configurations, fixture creation, verification and cleanup, not just copying.

### Observed HTTP results

The release loopback benchmark used 512 x 8 KiB files or 4 x 8 MiB files,
three interleaved repetitions per buffer/transfer-count cell. Single-upload
readiness includes extraction, validation and publication. Milliseconds:

| Fixture | No read-ahead, median [min, max] | 1 MiB read-ahead, median [min, max] |
| --- | ---: | ---: |
| 512 small files | 147.665 [122.927, 157.771] | 145.808 [144.026, 150.645] |
| 4 large files | 47.013 [46.194, 74.254] | 51.235 [44.557, 52.456] |

64 KiB and 256 KiB candidates also failed to establish a consistent improvement.
The four-transfer byte-verified batch, including upload and exported-stream
import/publication, had medians of 1,204.411 ms for small files and 378.151 ms
for large files without read-ahead. This checks bounded overlapping transfers,
not saturation of an external link. No network bandwidth, packet-loss, idle-read
cancellation or cross-host throughput guarantee follows from loopback.

### Linux primitive comparison

The separate disposable Lima experiment used Ubuntu 26.04.1, Linux
7.0.0-34-generic aarch64, four CPUs, a 12 GiB virtual disk, and three owned
768 MiB loopback images. Tools: e2fsprogs 1.47.2, xfsprogs 6.18.0,
btrfs-progs 6.17.1. This is a Python/syscall experiment, not an ev benchmark.

Each file method included data/metadata fsync; totals below include final
`syncfs`. Three interleaved method repetitions, warm caches. Single-worker
median milliseconds:

| Filesystem/method | 512 x 4 KiB | Mixed 17 MiB | 4 x 8 MiB |
| --- | ---: | ---: | ---: |
| ext4 read/write | 552.458 | 247.653 | 20.613 |
| ext4 copy_file_range | 598.042 | 255.387 | 22.542 |
| XFS read/write | 466.116 | 181.345 | 16.672 |
| XFS FICLONE | 297.721 | 143.933 | 2.786 |
| Btrfs read/write | 513.719 | 291.359 | 25.220 |
| Btrfs FICLONE | 483.943 | 265.858 | 4.257 |
| Btrfs writable snapshot | 1.590 | 1.661 | 1.562 |

ext4 rejected FICLONE with errno 95. `copy_file_range` did not justify a new
ext4-specific path in these trials; Rust's existing copy path remains the
baseline. On reflink filesystems `copy_file_range` can share extents, so it is
not an independent byte-copy control.

XFS small-file FICLONE improved from 297.721 ms at one worker to 182.360 ms
at four. Btrfs instead regressed from 483.943 ms at one worker and 438.976 ms
at two to 1,361.129 ms at four. File methods verified hashes, modes, nanosecond
mtimes, source/sibling write independence, and survival after source deletion.

Btrfs snapshots require prepared subvolumes, exclude nested subvolume contents,
and change lifecycle/composition semantics. They are not implemented as a store
backend here. Three final delete calls returned in 1.752 ms; waiting for eleven
accumulated pending deletions and syncing took 26.162 seconds. Data Used fell to
zero, but allocated chunks did not shrink. This is internal cleanup, not host
reclamation timing or an isolated per-snapshot deletion cost.

Run the reproducible primitive lab **only inside a disposable Linux guest** with
sudo and filesystem tools installed. It refuses an existing lab directory,
formats only newly allocated loop devices, and unmounts/detaches its own fixtures.
It retains three sparse images; allow at least 3 GiB free plus guest/tool space.
Never substitute a real device or use production state paths.

```sh
bash scripts/volume-linux-lab.sh /tmp/ev-volume-lab-new
```

The lab emits JSON samples and checks nested-subvolume and deletion behavior.
Worker order and filesystem order are not randomized. Per-file fsync, Python,
virtual storage and shared host caches affect results. It does not test sparse
files, ACLs, crashes, real-device throughput, or physical exclusive allocation.
No filesystem conversion or privileged host mount is required by ev.

## Decision

Keep native directory volumes, bounded file workers and capability-probed file
cloning. Preserve portable ordered tar transfer and bounded chunks; retain the
unbuffered upload path because read-ahead did not establish a readiness win. Do not
add a Git-specific transfer protocol, speculative extraction pool, ext4-specific
syscall path, or Btrfs snapshot backend from these measurements alone. A future
snapshot backend needs explicit subvolume ownership, composition, quiescence,
recovery, and reclaim policy, plus representative production readiness evidence.
