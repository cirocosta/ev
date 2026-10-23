# Containerd COW experiment

This experiment exercises the storage primitives required by
[#396](https://github.com/cirocosta/ev/issues/396). It does not enable sandbox
sessions. It uses the current Git materializer, the containerd metadata service,
non-expiring leases, the stock OverlayFS snapshotter and real runc tasks.

The initial checks cover independent Git administration, dirty resume after
remount, base/sibling isolation, lease transfer under synchronous GC, parent
retention, explicit snapshot deletion and disposable container roots. The
measurement lane compares repeated private directory provisioning with active
snapshot children of one materialized base. The recovery extension adds bounded
process-exit windows, a separately owned daemon restart and parallel creation
under containerd GC. The supported execution boundary remains separate
acceptance work in the
[implementation plan](../sandbox-plan.md).

## Initial result

Continue with the storage design and its failure/recovery work. The initial
ext4 run shows that warm COW creation avoids the directory baseline's repeated
tree-wide materialization and sync cost. This supports further implementation;
it does not complete the experiment gate or establish production latency.

The run used a 4-vCPU, 8-GiB Incus VM, Ubuntu 26.04.1, Linux 7.0.0-38, ext4,
containerd 2.3.4 and runc 1.5.1. Go 1.27.1 built the test sources committed in
`77aefd3`. Measurements ran on October 23, 2026 UTC
(October 22 in Toronto). The VM's default `/tmp` is tmpfs, so the published run
uses an explicitly verified ext4 `TMPDIR`; exploratory tmpfs numbers are excluded.

| Additional files | Phase | Samples | Median ms | Observed p95 ms |
| --- | --- | --- | --- | --- |
| 100 | Directory creation | 30 | 78.57 | 144.46 |
| 100 | COW creation | 30 | 23.61 | 36.07 |
| 100 | COW remount/read | 30 | 3.06 | 6.24 |
| 10,000 | Directory creation | 30 | 4,144.92 | 5,512.44 |
| 10,000 | COW creation | 30 | 33.17 | 59.01 |
| 10,000 | COW remount/read | 30 | 3.63 | 5.35 |

The single immutable-base observations were 153.49 ms and 3,933.11 ms.
The larger COW creation group had a 214.31 ms maximum; report the raw spread,
not just the median. Image acquisition used already cached daemon content.
All isolation, Git preservation, lease handoff and runtime-root checks passed.

Evidence: [raw test output](containerd-cow/2026-10-22/raw.log),
[aggregate JSON](containerd-cow/2026-10-22/summary.json),
[machine and binary identity](containerd-cow/2026-10-22/environment.txt), and
[available space after cleanup](containerd-cow/2026-10-22/space-after.txt).
The test binary's SHA-256 is recorded with the environment. The samples include
the actual daemon-reported snapshotter root and filesystem observations.

Validation also passed `make fmt check test`, tagged lint, the live correctness
checks under `-race`, and an explicit wrong-binary rejection check. A scratch
install served a local client and a client in the dedicated VM using private
`EV_STATE`/`EV_HOME`; the scratch server was stopped afterward. Final containerd
inventory contained no experiment namespaces. These checks do not cover the
remaining production or crash-recovery milestones.

## Recovery and workload extension

The extension covers eleven actual subprocess exits after prepare, mount,
populate, sync, unmount, commit, retention attachment, temporary-lease release,
ready-data writes, deletion and final retention release. The parent owns the
namespace, provisioning lease and mountpoint before launching each subprocess.
Exit bypasses subprocess cleanup. A fresh client inventories the snapshots;
active storage is remounted and committed storage is read through a protected
view. Retained bytes survive without calling the materializer. Missing ready
storage returns `NotFound`; this is a backend observation, not proof that ev's
future reconciler refuses to recreate lost storage.

A separate test starts containerd with its own root, state and Unix socket,
syncs a dirty active snapshot, stops that daemon, starts it again and remounts
the same allocation. It never restarts the worker's shared service. This proves
storage recovery across graceful daemon restart without a live task. It does
not prove task survival or power-loss durability.

The parallel lane runs five batches of four operations for directory creation,
COW creation and COW remount/read. Its repository contains one small tracked
file; the sequential lane remains the high-entry-count comparison. All twenty
COW children remain retained while an independent goroutine repeatedly drops
experiment-owned temporary leases with synchronous GC. The lane observes all
twenty children unmounted, then mounted, then logically removed. Snapshotter
usage and filesystem availability are separate observations. Removing snapshot
metadata does not establish that blocks have already been reclaimed.

A separate 32-MiB lower file exercises one-byte copy-up, mmap read/write with
`msync`, dirty remount and sibling isolation. The file-watch check requires the
`IN_MOVED_TO` event for an atomic save's destination. These are filesystem API
checks, not a claim about every editor or build system. The observed copy-up
allocates a full upper file for a one-byte modification.

The full live extension and its race run passed. Independent review found and
fixed committed-snapshot inspection, batch-timing overhead, rename-event
coverage, cleanup retention and daemon reconnect/shutdown issues. Failed mount,
backend inventory or deletion cleanup retains leases and the owned daemon
root. The daemon shutdown path has bounded graceful and forced waits.

The four-way small-repository lane observed the following operation times:

| Phase | Samples | Median ms | Observed p95 ms |
| --- | --- | --- | --- |
| Directory creation | 20 | 52.90 | 73.13 |
| COW creation | 20 | 47.00 | 76.38 |
| COW remount/read | 20 | 3.80 | 8.37 |
| Logical child removal | 20 | 2.69 | 9.46 |

Five batches are too few for a batch-latency p95. The collector completed 29
synchronous GC cycles. The twenty children accounted for 1,802,240 bytes and
380 inodes in snapshotter upper-layer usage both before and during mounting.
The 32-MiB file's one-byte change increased upper usage from 4,096 bytes to
33,558,528 bytes; the one sync/write observation took 35.48 ms. These numbers
support measuring copy-up amplification explicitly, not a per-volume quota or
exclusive-space guarantee.

Evidence: [raw extension output](containerd-cow/2026-10-22-recovery/raw.log),
[aggregate JSON](containerd-cow/2026-10-22-recovery/summary.json),
[environment and binary identity](containerd-cow/2026-10-22-recovery/environment.txt),
[source hashes](containerd-cow/2026-10-22-recovery/source-sha256.txt),
[live race output](containerd-cow/2026-10-22-recovery/race.log), and
[space after cleanup](containerd-cow/2026-10-22-recovery/space-after.txt).
The extension repeated the sequential samples, but a race verification process
briefly overlapped their initial part. The initial 30-sample table above remains
the reference sequential comparison. The parallel lane ran after that race
process exited. Final shared-daemon inventory contained only its pre-existing
`default` namespace; the separately owned daemon root was removed.

The initial extension left high-entry-count parallel work and real source
builds to the workload slice below. The experiment gate remains open for many
active containers, active background writers across restart, syscall/I/O failure injection,
unclean daemon termination and physical-reclamation latency. The subprocess
cutpoints establish process-failure windows, not storage-device fault handling
or a production intent/reconciliation protocol. No session binding, event fold,
execution policy or automatic collection is implemented by these tests.

## Pinned-source workload extension

The workload slice imports a `git archive` of ev commit
`8a2f7aed79f064bbd30e207d4547acc10f8ab75f` into the fixture repository. The source
archive SHA-256 is
`75478cd4f47303df32754c3d7bbdfa414d5204c79c91b30c8b28904f65b8b0e0`.
The archive hash identifies the tested bytes; the commit is operator-supplied
provenance that the commands below reproduce. The fixture has private Git
administration and the complete history of that imported source snapshot,
not the upstream repository's full ancestral history.

A private copy of Go 1.27.1 runs inside the dedicated VM. Setup downloads the
pinned module graph and checks `go mod verify`. Both counterparts share the
verified module-download cache and use separate compiler caches. Cold compiler
population, counterpart cache warmup, module download and source import happen
outside all samples. Timed commands set `GOPROXY=off`, `GOSUMDB=off` and
`GOTOOLCHAIN=local`; this disables module/toolchain downloads, not arbitrary
network access from test processes.

The repeated build command is `go build -trimpath -mod=readonly -o <output>
./cmd/ev`. These are unchanged-source warm builds: they exercise source scanning
and Go's cache reuse, not repeated cold compilation or edit-triggered linking.
The test command is `go test -trimpath -mod=readonly -count=1 ./internal/project
./internal/event`; `-count=1` executes the tests every time. Counterpart order
alternates by sample. Both build outputs must match byte for byte, both package
test commands must pass, and the worktrees must remain clean. A staged file,
further dirty contents and an untracked file then survive COW remount without
appearing in the private directory counterpart.

The high-entry parallel workload repeats the four-way creation/resume lane with
10,000 additional tracked files, twenty children and synchronous GC running
throughout. Its timing includes private-directory materialization and durability
barriers for that full tree; COW creation writes only per-child Git metadata.
It does not run four builds concurrently or measure application admission queues.

The authoritative workload run passed with twenty samples per group:

| Phase | Directory median ms | COW median ms | Directory p95 ms | COW p95 ms |
| --- | --- | --- | --- | --- |
| Unchanged-source warm build | 130.14 | 131.82 | 146.87 | 193.04 |
| Forced package tests | 5,402.03 | 5,388.66 | 5,933.82 | 5,592.34 |
| Four-way creation, 10,000 additional files | 5,419.20 | 66.84 | 6,151.57 | 190.92 |

COW remount/read in the high-entry lane had a 3.25-ms median and 4.01-ms
observed p95. The collector completed 1,164 synchronous GC cycles while all
children remained retained. Creation benefits persisted under this bounded
load; cached builds and package-test times were similar between counterparts.
The binary outputs matched within the run (39,975,566 bytes). Import-commit
metadata varies between runs, so this is counterpart equality, not a claim of
bit-for-bit reproducibility across independently imported fixture histories.
Compiler caches and binary outputs reside in private test-owned ext4 directories
outside the workspace trees; the module-download cache is shared. The package
tests also create ordinary temporary fixtures outside those trees. These are
read-mostly source/build cases, separate from the large copy-up write workload.

Evidence: [raw workload output](containerd-cow/2026-10-22-workload/raw.log),
[aggregate JSON](containerd-cow/2026-10-22-workload/summary.json),
[environment and artifact identity](containerd-cow/2026-10-22-workload/environment.txt),
[measured source hashes](containerd-cow/2026-10-22-workload/source-sha256.txt), and
[space after cleanup](containerd-cow/2026-10-22-workload/space-after.txt).
No race or other benchmark job overlapped this workload run.

The separately labeled incremental lane overwrites one fixed Go source file
with a distinct unused constant value before every sample. It then runs
`go build -x -trimpath -mod=readonly -o <output> ./cmd/ev` and requires the
actual main-package compiler invocation and linker invocation in Go's trace.
The source edit and proof checks are outside timing; the build subprocess and
`-x` trace capture are included. Both counterparts receive identical edits and
alternate order. This is main-package compilation and linking after a trivial
source edit, not a cold dependency build or a large semantic change. Forced
package tests run after the incremental samples. The generated source is then
removed before clean-worktree and retained-state checks.

The source-edit run passed twenty samples per counterpart. Directory builds had
a 936.09-ms median and 1,026.57-ms observed p95; COW builds had a 942.40-ms
median and 1,049.44-ms observed p95. All forty samples proved actual main-package
compilation and linking. Final binaries matched (39,973,838 bytes), and the
post-build package tests passed for both counterparts. This workload did not
show a material build-time advantage from COW storage; its measured benefit
remains avoiding full-tree provisioning.

Evidence: [raw incremental output](containerd-cow/2026-10-22-incremental/raw.log),
[aggregate JSON](containerd-cow/2026-10-22-incremental/summary.json),
[environment and artifact identity](containerd-cow/2026-10-22-incremental/environment.txt),
[measured source hashes](containerd-cow/2026-10-22-incremental/source-sha256.txt), and
[space after cleanup](containerd-cow/2026-10-22-incremental/space-after.txt).
The incremental benchmark ran after the warm/high-entry benchmark finished.

A later combined [live race run](containerd-cow/2026-10-22-incremental/race.log)
passed both source-workload modes with two samples each and the full twenty-child
high-entry lane. Its [binary metadata](containerd-cow/2026-10-22-incremental/race-environment.txt)
records the race build. It started after both benchmarks finished. The harness
is race-instrumented; its invoked compiler and package-test commands keep their
ordinary build flags. No race timings enter the aggregate performance tables.
Final containerd inventory contained only the pre-existing `default` namespace.
Independent review passed after fixing the observed `GOROOT=''` prefix on Go's
linker trace command; the parser requires the actual tool executable after any
leading environment assignments.

Build and copy the operator-owned fixtures without installing host tools:

```sh
source_commit=8a2f7aed79f064bbd30e207d4547acc10f8ab75f
git archive --format=tar "$source_commit" -o /tmp/ev-cow-source.tar
tar -C "$(go env GOROOT)" -czf /tmp/ev-cow-go.tar.gz .
go test -tags cowexperiment -c -o /tmp/project-cow-workload.test ./internal/project
incus file push /tmp/ev-cow-source.tar /tmp/ev-cow-go.tar.gz \
  /tmp/project-cow-workload.test scripts/cow-workload.sh ev-sandbox-396/root/
incus exec ev-sandbox-396 -- sh -c \
  'mkdir -p /root/cow-build-tools/go; tar -xzf /root/ev-cow-go.tar.gz -C /root/cow-build-tools/go'
incus exec ev-sandbox-396 -- sh /root/cow-workload.sh \
  /root/project-cow-workload.test /root/ev-cow-source.tar \
  /root/cow-build-tools/go/bin/go "$source_commit" /root/cow-workload-evidence
```

The workload script's default `warm` mode runs the unchanged-source build and
high-entry parallel tests. Set `EV_COW_WORKLOAD_MODE=incremental` inside the guest
to select only the source-edit compilation test, with a fresh output directory.

```sh
incus exec ev-sandbox-396 -- env EV_COW_WORKLOAD_MODE=incremental \
  sh /root/cow-workload.sh /root/project-cow-workload.test /root/ev-cow-source.tar \
  /root/cow-build-tools/go/bin/go "$source_commit" /root/cow-incremental-evidence
```

Both modes default to twenty build samples per counterpart. `EV_COW_SAMPLES`
changes the build sample count; the parallel lane always uses five batches of
four. Use a fresh output directory.
The ordinary experiment script does not require build fixtures; it skips the
opt-in real-source test when they are absent. Run benchmarks and race checks
separately, and never use race-instrumented timings for performance claims.
The workload checks use the existing five-minute storage-lab deadline; network
and cold compilation setup has its own ten-minute deadline.

## Run

Use a disposable Linux VM with root access, containerd 2.3.4 on `PATH`, runc
1.5.1, Git, util-linux, cgroup v2 and OverlayFS. Both the fixture directory and
the daemon's snapshotter root must reside on ext4. The test reads the actual snapshotter root
from containerd's introspection service and verifies its filesystem. Run the
test binary beside the daemon in the same filesystem namespace. A remote
containerd endpoint is unsupported. The task test pulls a digest-pinned public
Alpine image; internet access is required if its content is not already cached.

Build the tagged test binary from this checkout. It is not part of `ev install`.
The ordinary test suite skips these privileged tests.

```sh
go test -tags cowexperiment -c -o /tmp/project-cow.test ./internal/project
incus file push /tmp/project-cow.test scripts/cow-experiment.sh ev-sandbox-396/root/
incus exec ev-sandbox-396 -- sh /root/cow-experiment.sh \
  /root/project-cow.test /root/cow-evidence
```

The VM name above is the explicitly created test VM, not a VM created by the
script. The output directory must not exist. The script verifies that the binary
contains the required tests, records the environment, and runs all checks with
30 samples per warm phase. `EV_COW_SAMPLES` selects 1-1,000 samples for exploratory
runs; the five-minute per-workload deadline still applies. Use fewer samples
when running under the race detector, and do not publish race-instrumented
timings as performance measurements.

Copy only the evidence files after the command finishes:

```sh
mkdir -p .agi.local/cow-evidence
incus file pull ev-sandbox-396/root/cow-evidence/raw.log .agi.local/cow-evidence/
incus file pull ev-sandbox-396/root/cow-evidence/environment.txt .agi.local/cow-evidence/
incus file pull ev-sandbox-396/root/cow-evidence/space-after.txt .agi.local/cow-evidence/
uv run --with polars python scripts/cow-summarize.py \
  .agi.local/cow-evidence/raw.log > .agi.local/cow-evidence/summary.json
```

Each test creates a random private containerd namespace. Cleanup unmounts before
releasing leases. Failed task/container/unmount cleanup retains the namespace
and leases for inspection. Never remove that backing while a process or mount
still uses it. The script retains its output directory; it does not prune other
namespaces, images, machines or host directories.

## Measurement boundaries

Two deterministic repositories contain 100 and 10,000 additional small files,
plus one original file. Each has full private Git history. Source acquisition
and base preparation each have one sample per workload; they are observations,
not distributions. The base is detached and contains no allocation's owner
record, task branch or reflogs. Every measured child is checked against its
directory counterpart for refs, HEAD and index outside the timed region.

| Phase | Included work |
| --- | --- |
| `source_acquisition` | Initial fetch into the existing private acquisition cache design |
| `base_prepare_sync_commit` | Empty active snapshot, mount, history copy, checkout, verification, allocation metadata removal, full sync, unmount and commit |
| `directory_create` | Existing `Provisioner.Checkout`, full verification/sync and durable directory publication |
| `cow_create` | Prepare, mount, private branch/owner setup, sync of changed Git metadata and parents, unmount |
| `cow_resume` | Snapshot kind/parent check, mount, one retained file read and unmount |
| `image_acquire_unpack` | Digest-pinned pull/unpack into the test namespace; daemon content cache may already be warm |
| `runtime_first_write_retire` | Private image root, real task writing root/workspace, task/container/root deletion |
| `runtime_recreate_retire` | New private root, real task checking root loss and retained workspace, retirement |

Warm samples retain each workspace until the workload ends. Directory creation
always precedes COW creation in a pair; this is a mechanism experiment, not a
randomized capacity study. It has no model call, event-journal publication,
admission queue, production mount verification or multi-session ownership scan.
Its resume timing is not end-to-end session resume latency. Metadata sync paths
are specific to this fixture's private branch and `main` input.

The harness reports wall-clock nanoseconds as raw JSON samples. The summarizer
reports milliseconds, median/min/max, and an observed nearest-sample p95 only
for groups with at least 20 samples. Thirty samples provide a small observed
distribution, not a stable tail-latency or capacity guarantee. Filesystem free
bytes/inodes are observations; they do not establish per-snapshot exclusive
space or immediate physical reclamation after metadata deletion.

The explicit lease handoff test runs synchronous GC after dropping temporary
protection and after releasing the base cache. It verifies that the child keeps
its parent. It also proves that a lease does not prevent explicit snapshot
removal. Production code still needs binding/use fences before deleting data.
