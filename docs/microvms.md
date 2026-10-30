# Native Firecracker lifecycle (experimental)

`ev vm up` prepares a minimal Linux x86_64 image containing ev, starts
Firecracker, and waits for the guest server to answer its API. It is a local
trusted-user prototype, not yet a cluster compute pool. The low-level `run`
command remains available for explicitly supplied kernels and root images.

No host credentials, settings, journals, directories, or external network are
inherited. The guest runs as root inside its own VM with loopback enabled. It
includes basic Alpine utilities and real Bash, not a development toolchain. Model access needs a later explicit
network and credential setup; booting the server does not supply either.

## Quick start

Run on the Linux machine that will host the VMs. Install `curl`, `ldd` (usually
`libc-bin`), Bash, and `mkfs.ext4` (`e2fsprogs`). An administrator must grant the account
running ev access to `/dev/kvm`, normally through the `kvm` group:

```sh
sudo usermod -aG kvm "$(id -un)"
```

Log in again or restart the ev service after its work finishes so the process
inherits its new group. A temporary device ACL can be reset by host services;
prefer group membership. For a current terminal whose account is already in the
group, `sg kvm -c 'ev vm doctor'` can check access without restarting the server.
Ev never invokes sudo or changes host permissions itself.

```sh
ev vm doctor
ev vm up --state ./my-vm
# in another terminal, from the same directory:
ev sessions --remote vm:./my-vm
ev vm shutdown --state ./my-vm
```

`up` stays in the foreground as the VM supervisor. Guest init executes a Bash
runtime self-check before starting ev. The host announces readiness only after
an actual ev API response and prints the guest connection argument. Use
`--cwd /work` for guest sessions. `vm:DIR` connects only to that VM's private
proxy; failures never start a host server or execute guest work on the host.
Both ordinary requests and raw event following use the same proxy.

The first launch downloads SHA-256-pinned Firecracker 1.17.0, Linux 6.18.51,
and Alpine 3.24.2 assets over HTTPS, then builds an ext4 image without root mounts.
Downloads and extracted contents are bounded. The kernel pin is from the official
Firecracker CI bucket, not a publisher signature. The current trusted ev binary
and installed Bash, with their `ldd`-resolved runtime libraries, are copied; no
arbitrary image binary is executed on the host. Runtime assembly is validated on
glibc-based Ubuntu 26.04 x86_64; other libc combinations remain unverified. This
is a minimal runtime image, not a promise that every optional tool, provider, or
native integration is installed.

Assets and images are cached under `$XDG_CACHE_HOME/ev/microvm/v1`, or
`$HOME/.cache/ev/microvm/v1`. `--cache DIR` selects a private cache, including one
prepopulated with the exact pinned assets. Initial guest defaults are one vCPU,
512 MiB RAM and a 512 MiB writable root disk. The base image contains no generated
server identity or sessions. Each private disk creates those at first boot.

Restart with the same `up --state DIR`: it reuses the stored configuration, private
disk, identity and sessions. It does not silently upgrade an existing guest when
the host executable changes. New automatic guests retain the kernel and VMM
in private state. After the first successful launch, an evicted image cache does
not prevent restart: the private disk is reused without reopening or hashing its
original base image. Retained boot assets are hash-verified on each launch. Use a
new state directory to try a new build. A missing established private disk is an
error, never a request to clone a fresh base. Recovery can finish a first
preparation only when durable history proves that safe. Disks and logs are not
automatically deleted.

## Requirements

- Linux with read/write access to `/dev/kvm` and kernel pidfd support.
- A compatible Firecracker executable, guest kernel, and bootable ext4 root image.
- Trusted, stable asset files with independently verified SHA-256 digests.
- A private state directory on persistent storage, with a path of at most 80 bytes.

KVM presence alone is insufficient. This initial runner does not configure the
Firecracker jailer, cgroups, networking, or a dedicated host account. Do not treat
it as a hardened service for hostile workloads. CPU and guest RAM are configured;
the command does not enforce aggregate host budgets or writable disk growth limits.

## Low-level run with supplied assets

Prepare a JSON configuration using absolute paths and actual SHA-256 digests:

```json
{
  "firecracker": {"path": "/absolute/firecracker", "sha256": "REPLACE_WITH_DIGEST"},
  "kernel": {"path": "/absolute/vmlinux", "sha256": "REPLACE_WITH_DIGEST"},
  "rootfs": {"path": "/absolute/rootfs.ext4", "sha256": "REPLACE_WITH_DIGEST"},
  "cpus": 1,
  "memory_mib": 512,
  "boot_args": "console=ttyS0 reboot=k panic=1 pci=off root=/dev/vda rw init=/sbin/init"
}
```

The root image supplies init and guest services. No credentials or host directories
are injected. The generated manifest has a root drive and vsock device, but no
network device. Vsock does not supply Internet access or an ev protocol bridge.

```sh
cargo build -p ev-cli
# choose a NEW private directory; do not use personal ev server state.
target/debug/ev vm run --state /tmp/ev-vm-example --config /absolute/vm.json
```

Run stays in the foreground until Firecracker exits. The source disk is cloned
with FICLONE where supported, otherwise byte-copied, into private staging. Only
complete, synchronized copies are renamed to `rootfs.ext4`. Subsequent runs reuse
that private disk and require the identical configuration. Kernel and VMM hashes
are verified before each run; the source root image is needed only to prepare a
private disk. Low-level runs do not copy their supplied boot assets into state.
Changes require a new state directory in this first version.

Console output is retained in `vmm-GENERATION.log`. A `running` record means the
host observed a spawned process, not that Linux booted or a guest ev server is
healthy. A zero VMM exit code is not proof of clean guest filesystem shutdown.

## Status, shutdown, forced stop, and recovery

For automatic guests, `ev vm shutdown --state DIR` asks Firecracker to send
CtrlAltDel to guest PID 1. Guest init requests the ev shutdown API, waits for the
server, stops the bridge, syncs and remounts the root read-only. It then requests
guest reboot, which terminates this pinned Firecracker configuration; its kernel
does not provide a poweroff device.
A failed graceful shutdown does not silently become a forced kill. API acceptance
is not completion: inspect the supervisor outcome and serial log. The guest's
`EV_GUEST_SHUTDOWN_SYNCED` report is not a power-loss durability proof, and a
compromised guest can forge it. `up` rejects a zero VMM exit without that report.

From another terminal:

```sh
target/debug/ev vm status --state /tmp/ev-vm-example
target/debug/ev vm stop --state /tmp/ev-vm-example
```

Status prints the last durable record; it is not a live health probe. Stop and
Ctrl-C request **forced termination**, not graceful guest shutdown. Stop checks the
recorded host boot ID, then opens a pidfd before checking process start time and
signaling that specific process. A reused PID is never signaled. The foreground
supervisor reaps its child and publishes the exit record. Stop does not wait or
publish an outcome; inspect status afterward.

If the supervisor dies, a VMM can outlive it. A new run refuses unresolved state,
even if it acquired the directory lock. Stop can terminate an orphan with a
recorded identity. Then explicitly reconcile:

```sh
target/debug/ev vm recover --state /tmp/ev-vm-example
```

Recovery requires exclusive ownership. It resolves pre-spawn preparation, a
recorded process that is absent, or a previous host boot. It never adopts a live
VMM or claims an orphan was reaped. The spawn-to-identity-publication crash window
is deliberately fail-closed: on the same boot, a launch without a recorded process
identity cannot be automatically recovered. Preserve its evidence and establish
manual termination before considering reuse; a host reboot resolves that ambiguity.

Choose a state path under a trusted parent directory. State transitions use
synchronized temporary files and atomic rename. Keep the
state directory and its lock inode intact. Never unlink/replace the directory or
lock while a VMM may exist. This is cooperative ownership among trusted processes,
not protection against another process with the same account. Disks and logs are
retained; there is no automatic deletion or disk-fork command.

## Verification and next boundary

```sh
cargo test -p ev-vm -- --nocapture
cargo test -p ev-cli --test vm -- --nocapture
```

Unit fixtures use small executable stand-ins for process supervision; they do not
prove KVM boot, Firecracker configuration compatibility, or guest readiness. A
real boot requires explicit assets and accessible KVM. Keep that result separate
from fixture tests.

The opt-in KVM smoke expects a trusted guest init that writes
`EV_VM_SMOKE_READY` to its serial console and powers off. It asserts the marker
and a zero VMM exit within 120 seconds; it does not establish guest ev readiness.
Supply the pinned configuration above and a **new**, short private state path:

```sh
EV_VM_SMOKE_CONFIG=/absolute/vm.json \
EV_VM_SMOKE_STATE="$PWD/.agi.local/kvm-smoke-1" \
cargo test -p ev-vm --test kvm -- --ignored --nocapture
```

Smoke disks and logs remain at that path, including on failure. The test refuses
an existing path and does not delete evidence. It is ignored in the default suite.

The CLI also has an opt-in full guest-server journey. It creates two guests,
uses both client transports, checks independent writes, moves only its own cache
out of the way, and checks restart, forced stop, and supervisor-crash recovery.
It uses no model provider and retains its evidence directory. The caller's cache
is read only as a source of pinned downloads; missing assets are fetched into the
test's own cache.

```sh
cargo build --release -p ev-cli
EV_VM_TEST_BINARY="$PWD/target/release/ev" \
EV_VM_LIVE_DIR="$PWD/.agi.local/vm-live-new" \
EV_VM_LIVE_CACHE="$HOME/.cache/ev/microvm/v1" \
cargo test -p ev-cli --test vm_live -- --ignored --nocapture
```

Use a new, short evidence directory on every run. These tests require actual KVM
access; a compile or a default-suite ignore is not a live pass.

The guest server owns its journals and native subagents independently of the
existing worker-only pod lifecycle. The private host proxy intentionally grants
guest-local administrator access to its owning host account. It is not an
authenticated cluster route: never expose it to untrusted peers. Cluster routing,
scoped credentials and egress, guest upgrades, development images, aggregate
resource admission, and host hardening remain separate work.
