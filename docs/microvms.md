# Native Firecracker lifecycle (experimental)

`ev vm` is a local Linux lifecycle foundation, not yet a managed compute pool.
It runs a supplied Firecracker executable as a foreground child. It does not
configure the personal ev server, install assets, forward credentials, expose a
remote API, or create a guest ev image. Existing pod providers are unchanged.

## Requirements

- Linux with read/write access to `/dev/kvm` and kernel pidfd support.
- A compatible Firecracker executable, guest kernel, and bootable ext4 root image.
- Trusted, stable asset files with independently verified SHA-256 digests.
- A private state directory on persistent storage, with a path of at most 80 bytes.

KVM presence alone is insufficient. This initial runner does not configure the
Firecracker jailer, cgroups, networking, or a dedicated host account. Do not treat
it as a hardened service for hostile workloads. CPU and guest RAM are configured;
the command does not enforce aggregate host budgets or writable disk growth limits.

## Run one VM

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
that private disk and require the identical configuration. Assets are verified
before each run. Changes require a new state directory in this first version.

Console output is retained in `vmm-GENERATION.log`. A `running` record means the
host observed a spawned process, not that Linux booted or a guest ev server is
healthy. A zero VMM exit code is not proof of clean guest filesystem shutdown.

## Status, forced stop, and recovery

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

State transitions use synchronized temporary files and atomic rename. Keep the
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

The next slice needs a reproducible guest image running a full ev server, a
health-checked vsock bridge, and a trust-preserving remote route. A guest server
owns its own journals and native subagents; it must not be forced into the
existing worker-only pod lifecycle. Initialize a unique server identity per VM,
preserve it across restart, and never bake identities or credentials into images.
