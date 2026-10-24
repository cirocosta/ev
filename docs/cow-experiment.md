# Containerd COW experiment

`ev-cow-lab` is an experiment-only Rust crate. It compares independently
materialized Git directories with real containerd OverlayFS snapshots. It does
not register a workspace backend, bind tools to containers, implement session
ownership, or add automatic garbage collection (GC). Managed workspaces remain
ordinary directories, not OS sandboxes.

The historical behavior reference is Go revision
`3fc68d9f13f4619e57a1ab8a98489e88244fdf55`, specifically
`internal/project/cow_*_linux_test.go` and `scripts/cow-*`. This port targets Rust
main `2c5ef69d7dad56f7a3ba833f90a3375e9067cb9c`. No historical timing values are
Rust results.

## Safety and prerequisites

Run live checks only as root in an explicitly owned disposable Linux x86_64 VM.
The runtime-root lane uses the pinned amd64 Alpine image. The checks mount
filesystems and download that image; do not run them against personal or shared
resources. The harness starts its own containerd,
with a fresh root, state directory, socket, and namespace. It accepts no shared
daemon address and never restarts a system service.

Requirements inside that VM:

- ext4 for both the fixture parent and the actual OverlayFS plugin root exported
  by containerd introspection;
- containerd with OverlayFS and `io.containerd.runc.v2`, runc, mount privileges,
  Git, GNU `cp`/`tar`, Python 3, and normal Linux utilities;
- network access for the pinned test image; for Rust build workloads, Cargo,
  rustc, a C linker, and initial dependency download access;
- a short, explicit fixture parent path (Unix sockets have path limits).

Building the `live` feature needs `protoc` (tested with 3.21.12).
`containerd-client = 0.9.0` generates its protocol bindings at build time. Set
`PROTOC` to an existing compiler if it is not on PATH. There is no protoc,
root, service, or network requirement for the default crate tests.

The crate inherits the workspace's `unsafe_code = deny`. Mounts and inotify use
safe nix APIs. A bounded Python standard-library fixture owns the shared mmap,
flushes it synchronously, and fsyncs its file; Rust does not expose an unchecked
mapping or weaken the workspace lint.

## Run

From the repository root, unprivileged:

```sh
cargo test -p ev-cow-lab -- --nocapture
cargo test -p ev-cow-lab --features live -- --nocapture
cargo clippy -p ev-cow-lab --all-targets --all-features -- -D warnings
cargo fmt -p ev-cow-lab --check
```

The second command compiles the live runner and runs nonprivileged helper tests;
all privileged integration tests remain ignored. To execute live tests inside
an owned VM, after building there, select an ext4-backed path. `/tmp` may be
tmpfs and is not a suitable default:

```sh
mkdir -m 700 /root/cow-fixtures
EV_COW_EXPERIMENT=1 EV_COW_ROOT=/root/cow-fixtures EV_COW_SAMPLES=2 \
  cargo test -p ev-cow-lab --features live --test live \
  -- --ignored --nocapture --test-threads=1 --skip rust_builds
```

`EV_COW_SAMPLES` defaults to 30 and must be between 1 and 1,000. A two-sample
run checks correctness, not a latency distribution. Parallel retention always
uses four workers in five batches, for both ordinary and 10,000-entry trees.
Each fixture is retained until its case finishes, so storage observations cover
growing retained volume counts.

For portable evidence capture, build the runner and integration test with
`cargo test -p ev-cow-lab --features live --no-run`. Use the paths Cargo prints
for `ev-cow-lab` and `tests/live.rs`. Transfer those exact binaries if the build
host differs from the disposable VM, then run this script **inside the VM**:

```sh
EV_COW_EXPERIMENT=1 EV_COW_SAMPLES=2 \
  bash scripts/cow-experiment.sh /path/to/ev-cow-lab /path/to/live-test \
  /root/cow-evidence
```

The output directory must not exist. The script records the environment and
binary hashes, inventories tests, keeps per-test output in `raw.log` while
printing it, and preserves the runner's failure status. An optional final
argument selects one of the eight named cases. Without a source archive it
skips `rust_builds`. `EV_COW_BINARY` overrides the binary path embedded in a
transferred integration-test executable.

## Coverage and semantics

| Case | Assertions |
| --- | --- |
| `fundamentals` | Active/committed/view kinds and parents; private branch, commits, repack, staged, dirty and untracked state through remount; independent Git administration; unchanged sibling/base; read-only view; lease handoff, child retention, explicit deletion despite a lease, parent-removal rejection, and synchronous GC. |
| `crashes` | Actual subprocess exit 73 after each of eleven cutpoints, fresh-client reconciliation without rematerialization, and missing ready storage reported unavailable without replacement. |
| `daemon_restart` | Reap and restart only the directly owned daemon; reopen the active snapshot and verify dirty data and lease resources without Prepare. |
| `runtime_roots` | Pull/unpack the pinned image; run two real containerd tasks through the task protocol; retire private writable roots while retaining a separately mounted workspace. The second task cannot see the first task's root-only mutation. |
| `file_apis` | 32 MiB lower file, one-byte copy-up with fsync, upper-layer byte/inode accounting, shared mmap with synchronous flush, inotify destination rename, remount persistence and unchanged sibling. |
| `creation` | 100- and 10,000-entry trees, source acquisition, durable base publication, directory/COW creation, resume, and equal refs/HEAD/index/owner bindings outside timed creation. |
| `parallel_retention` | Four-way creation/resume during concurrent synchronous containerd GC; 20 retained children; mounted versus unmounted usage; logical removal and absence checks. Includes 10,000-entry trees. |
| `rust_builds` | Paired warm and source-edit Rust executable builds, private compiler caches, offline timed samples, real compiler/link evidence, byte-identical binaries, package tests, clean sources and post-build dirty Git retention. |

The crash cutpoints are `prepare`, `mount`, `populate`, `sync`, `unmount`,
`commit`, `lease_attach`, `lease_transfer`, `readiness`, `deletion`, and
`acknowledgement`. These test process failure, not power-loss durability.

Every RPC has namespace metadata and a deadline (30 seconds ordinarily,
180 seconds for synchronous lease deletion). Four-way filesystem work runs on
joined blocking lanes, keeping synchronous provisioner fsync off the protocol
driver threads. Snapshot creation carries
`containerd-lease`. Handoff uses actual `AddResource` and verifies
`ListResources` with type `snapshots/overlayfs`; lease deletion sets `sync=true`.
A lease prevents GC, not an explicitly authorized snapshot removal. Namespace
existence or a successful `ctr` command is not a retention guarantee. `ctr` is
used only for the pinned image pull/unpack; containers and tasks use RPCs.

Containerd's optional snapshotter `Cleanup` method is not the lease GC barrier;
OverlayFS in containerd 2.2.2 returned Unimplemented during verification.
The harness therefore relies on synchronous lease deletion and namespace
removal, not that optional method.

The existing `ev-store::project::Provisioner` performs the Git selection and
independent materialization. Its public API publishes under its own managed
root. The experiment copies that published tree without hardlinks into the
base, detaches HEAD, removes allocation ownership/task refs/logs, and syncs
before commit. This extra source-base copy is included in base preparation,
not hidden in child timings. Child creation writes only private branch/owner
metadata and syncs the changed files and ancestor directories. It is not a
publication barrier for concurrent production writers.

## Rust build comparison

Prepare a repository-root source archive from a pinned Rust commit. The archive
must contain `Cargo.toml`, `Cargo.lock`, and all workspace members. The recorded
commit is an operator assertion; the archive SHA-256 records the actual input.
For example, before transferring to the VM:

```sh
git archive 2c5ef69d7dad56f7a3ba833f90a3375e9067cb9c > /tmp/rust-main.tar
```

Inside the VM, set the archive, commit, and absolute Cargo path:

```sh
EV_COW_EXPERIMENT=1 EV_COW_SAMPLES=2 \
EV_COW_SOURCE_ARCHIVE=/tmp/rust-main.tar \
EV_COW_SOURCE_COMMIT=2c5ef69d7dad56f7a3ba833f90a3375e9067cb9c \
EV_COW_CARGO=/root/.cargo/bin/cargo \
  bash scripts/cow-experiment.sh /path/to/ev-cow-lab /path/to/live-test \
  /root/cow-build-evidence rust_builds
```

This adapts the Go executable workload to the headless Rust `ev-validate`
executable in release mode, plus `ev-protocol` and `ev-validate` package tests.
It does not benchmark a full server/GUI build. Population is outside samples;
timed builds/tests are locked and offline. Each counterpart has a private target
directory; downloaded immutable registry data may be shared. Paths are remapped
for binary comparison. Order alternates per sample. Source edits insert a live
`black_box` call in `main`; verbose Cargo output must show the binary rustc
invocation and a newly produced linker map must exist. All source edits are
restored before cleanliness checks.

## Interpret evidence and failures

`COW_SAMPLE` reports monotonic elapsed nanoseconds by phase/sample. Other JSON
records include `COW_LEASE`, `COW_COPYUP`, `COW_STORAGE`, `COW_COLLECTOR`,
`COW_FILESYSTEM`, `COW_RECOVERY`, `COW_BUILD_SOURCE`, `COW_INCREMENTAL`,
`COW_BUILD_BINARY`, `COW_RUNTIME`, `COW_CLEANUP`, and `COW_PASS`.

```sh
uv run --with polars python scripts/cow-summarize.py /root/cow-evidence/raw.log
```

The summary suppresses p95 for fewer than 20 samples. Filesystem free space
includes daemon, source, baseline and unrelated files on the volume. Snapshot
usage is upper-layer accounting, not logical file size. Logical deletion and
immediate physical reclamation are different observations. No speedup claim
follows from one smoke run or from copying historical Go measurements.

On success, the harness checks tasks/containers/mounts, drops leases
synchronously, deletes its namespace, reaps its daemon, and only then removes
its newly created backing directory. Mountpoint Drop only unmounts and removes
an empty directory; it never recursively traverses a failed mount. Errors retain
backing and print its `COW_BACKING` path. Task creation, start, wait, or exit
errors retain container metadata, root snapshot and lease; immediate NotFound
cleanup responses do not prove an earlier mutation finished. The directly owned daemon is still
stopped/reaped on ordinary error unwinding. A forced process kill can bypass
that cleanup: inspect mounts, task/shim processes, daemon PID/socket, namespace,
and leases before reclaiming anything. Keep uncertain backing; do not apply a
recursive cleanup command to a live mount or restart a shared service.
