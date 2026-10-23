# Containerd COW experiment

This experiment exercises the storage primitives required by
[#396](https://github.com/cirocosta/ev/issues/396). It does not enable sandbox
sessions. It uses the current Git materializer, the containerd metadata service,
non-expiring leases, the stock OverlayFS snapshotter and real runc tasks.

The initial checks cover independent Git administration, dirty resume after
remount, base/sibling isolation, lease transfer under synchronous GC, parent
retention, explicit snapshot deletion and disposable container roots. The
measurement lane compares repeated private directory provisioning with active
snapshot children of one materialized base. Fault injection, daemon restart,
concurrent creators/collectors and the supported execution boundary remain
separate acceptance work in the [implementation plan](../sandbox-plan.md).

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

## Run

Use a disposable Linux VM with root access, containerd 2.3.4, runc 1.5.1, Git,
util-linux, cgroup v2 and OverlayFS. Both the fixture directory and the daemon's
snapshotter root must reside on ext4. The test reads the actual snapshotter root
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
