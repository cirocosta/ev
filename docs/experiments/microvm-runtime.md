# Firecracker runtime verification

On 2026-10-22, `internal/microvm` booted real Firecracker guests, retained
independent writable disks across a restart, and kept an exclusive disk lock
after supervisor death. The guest continued writing after that death. A second
writer could acquire the disk only after Firecracker exited.

The host vsock dialer also exchanged 57,344 bytes with a real guest. It bounds
setup to two seconds, checks the assigned host port acknowledgement and leaves
all subsequent guest bytes for the caller. No additional dependency is needed
for the host transport.

The caller selects and records an exact runtime directory before starting a
guest. `Start` creates it exclusively and refuses an existing directory without
changing its contents. Recovery therefore has an endpoint identity even when
startup does not return to its caller. This is a prerequisite for machine
journals; it does not implement journal replay or orphan adoption.

`StartPrepared` also accepts already verified executable and kernel handles.
It duplicates those handles, checks recorded root/data identities on the locked
disk descriptors, and executes through inherited descriptor 6. A binary fixture
proves that replacing the executable and kernel paths does not substitute the
bytes used by launch. The caller retains its original asset handles.

Verified orphan termination was exercised against a real guest using this
prepared launch path. The test recorded process and disk identities before
killing the supervisor. Recovery refused a wrong process start identity while
the guest continued writing. It then verified the recorded process, exact
incarnation arguments, working directory and inherited disk flocks before
signaling through a pidfd. The same pidfd confirmed death; the test reaped the
child and independently acquired the data-disk lock.

This verifies the process and file ownership layer of the
[managed worker plan](../cluster-plan.md). It does not provide an `ev cluster`
command, detached supervisor operation, ev guest readiness, network enrollment,
graceful shutdown, or session confinement. `Runtime.Close` and
`TerminateOrphan` forcefully terminate the VM.
The restart assertion covers previously synced data, not unsynced write recovery
or host power loss.

## Environment and assets

The test host was Linux amd64, kernel `7.0.0-30-generic`, with an Intel Core
i9-9900K and user access to `/dev/kvm`. Each guest used one vCPU and 128 MiB RAM.
The synthetic root and data filesystems were ext4; their host backing files were
under `/tmp` on tmpfs. These are lifecycle checks, not storage benchmarks or
host reboot durability measurements.

The input pins come from
[agentbox at 8c7adb1](https://github.com/cirocosta/agentbox/blob/8c7adb15cef88c1569b5cebf8ff9a8c919ea5e68/internal/runner/assets_linux.go).
The tests additionally verify the extracted Firecracker executable's digest.

| Asset | SHA-256 |
| --- | --- |
| Firecracker 1.17.0 archive | `06094a1108ae9e82aa4c23a775aa92758f53f1175d422270d9d6162cb9ade558` |
| Extracted Firecracker executable | `99ad0f5cd0514a88aad0e9ae8cfdb3cc3b4ab9d190e1194602406c786b5de7a5` |
| Linux 6.18.51 kernel | `946e164b5a50675341a5d0a6ac2b516711806267ed0c73e17c6289c97aad81ea` |
| Alpine 3.24.2 minirootfs | `c5ca053cfe1d85c5b96dff8b9bc57045f7f184a30ffb6b65776409ca90388677` |

## Reproduce

Use Linux amd64 with writable `/dev/kvm`, Go, curl, tar and `mkfs.ext4`.
The fixture uses no host mounts or host network changes. Run these commands
from the repository root. Keep the images and downloaded executables local.

```sh
mkdir -p .agi.local/microvm-assets
curl -fL --output .agi.local/microvm-assets/firecracker.tgz \
  https://github.com/firecracker-microvm/firecracker/releases/download/v1.17.0/firecracker-v1.17.0-x86_64.tgz
curl -fL --output .agi.local/microvm-assets/vmlinux \
  https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261008-40f3a4819490-0/x86_64/vmlinux-6.18.51
curl -fL --output .agi.local/microvm-assets/alpine.tar.gz \
  https://dl-cdn.alpinelinux.org/alpine/v3.24/releases/x86_64/alpine-minirootfs-3.24.2-x86_64.tar.gz
```

Verify the archive before extracting it:

```sh
printf '%s  %s\n' \
  06094a1108ae9e82aa4c23a775aa92758f53f1175d422270d9d6162cb9ade558 \
  .agi.local/microvm-assets/firecracker.tgz | sha256sum -c -
tar -xzf .agi.local/microvm-assets/firecracker.tgz \
  -C .agi.local/microvm-assets \
  release-v1.17.0-x86_64/firecracker-v1.17.0-x86_64
```

Use a new fixture directory. The script verifies Alpine before extraction;
the live tests verify the kernel, Firecracker archive and executable before use.

```sh
scripts/microvm-fixture.sh .agi.local/microvm-assets .agi.local/microvm-fixture
EV_MICROVM_ASSETS="$PWD/.agi.local/microvm-assets" \
EV_MICROVM_ROOTFS="$PWD/.agi.local/microvm-fixture/rootfs.ext4" \
  go test -race ./internal/microvm -count=1 -v
```

Without both environment variables, the real KVM tests skip. The ordinary
package tests still exercise bounded HTTP responses, cancellation, process
failure, concurrent close, inherited file handles and disk contention. The
runtime refuses missing files, symlinks, FIFOs and aliased writable disks.
The fixture build includes a static, blocking vsock echo program for the live
transport assertion. That program is test data, not the worker's guest service.

## Observed assertions

- `TestLiveIndependentDisksAndResume`: two simultaneous guests each reported
  boot count 1. Restarting the first with a new incarnation reported count 2;
  the sibling remained at count 1.
- `TestLiveSupervisorDeath`: a dedicated subreaper killed the supervisor,
  observed another completed guest write and a running Firecracker API, and
  failed to acquire the data lock. It killed and reaped Firecracker, then
  successfully acquired the lock.
- `TestLiveTimeoutBeforeReadiness`: a helper stalled after `InstanceStart`.
  The deadline killed its owned process group and the data lock became free.
- `TestLiveVsockRoundTrip`: the guest's immediate greeting and 57,344 echo
  bytes arrived unchanged through a real virtio-vsock connection.
- `TestLiveVerifiedOrphanRecovery`: independently recorded identity survived
  supervisor death. Wrong identity caused no signal; verified pidfd termination
  stopped the guest and released its inherited disk lock.

Ordinary process fixtures additionally cover an exited original flock owner,
an unrelated open file description holding the lock, mismatched executable and
disk identities, canceled recovery, and unsafe launch inputs. Observation alone
does not authorize termination. A missing API socket does not prove no writer
exists. `TerminateOrphan` does not remove endpoints or authorize disk reuse;
its caller must establish those separately.

The timeout harness waits for the group leader without reaping it, kills the
entire group, then reaps the leader. This prevents PID reuse during teardown.
Logs use regular files so a surviving descendant cannot hold a pipe open and
block the test runner. Ordinary failure paths also kill and join the directly
owned runtime before removing its endpoints.

## In-process machine owner

`TestLiveMachineOwnerRetainsStorage` exercised the machine journal, supervisor
owner, verified asset cache and prepared launch callbacks with real Firecracker.
Two start/forced-stop generations retained the same storage identities. The
synthetic guest's synced data-disk boot count advanced from 1 to 2, and each stop
was recorded as unclean. After pending work drained, journal replay matched the
owner's `Recorded` state.

Both disks excluded competing writers while running and released their locks
after stopping. The test also refused a second journal writer and a fresh
duplicate start operation. Status remained `Fenced`, and no `MachineReady` event
was written. This is an in-process owner test; it does not verify detached
supervisor restart or reattachment, ev guest readiness, or network enrollment.

After preparing the fixture above, run:

```sh
EV_MICROVM_ASSETS="$PWD/.agi.local/microvm-assets" \
EV_MICROVM_ROOTFS="$PWD/.agi.local/microvm-fixture/rootfs.ext4" \
  go test -race ./internal/cluster -run '^TestLiveMachineOwnerRetainsStorage$' -count=1 -v
```

## Transport constraint

Do not delimit requests by closing the host write side. An initial real guest
test did that before reading the echo; it received zero response bytes, and the
guest reported a broken pipe. Firecracker 1.17.0 maps host read EOF to a guest
shutdown with both send and receive flags, as its
[connection implementation and local-close test](https://github.com/firecracker-microvm/firecracker/blob/v1.17.0/src/vmm/src/devices/virtio/vsock/csm/connection.rs)
confirm. The successful test reads a known-length response before closing.
Production consumers must use framing such as ev's HTTP and WebSocket protocols.
Returning a connection does not promise TCP half-close semantics across the VMM.
