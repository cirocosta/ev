# MicroVMs

The experimental `ev vm` commands supervise microVMs: small Linux guests run
by [Firecracker](https://firecracker-microvm.github.io/), a virtual machine
monitor (VMM). `ev vm up` boots its own ev server for isolated testing. It has
no external network and cannot run model turns. It serves requests and event
streams to the host via `--remote vm:DIR`, where `DIR` holds guest state.
Read [Getting started](getting-started.md) and [Sessions](sessions.md) first.

For low-level `ev vm run`, supply a Firecracker binary, kernel, and root
image. It adds no ev server. `ev vm doctor` checks what `up` needs.
`status`, `shutdown`, `stop`, and `recover` work on guests from `up` or `run`.

Run only workloads you trust: `ev vm` is not hardened against a hostile guest.
No Firecracker jailer drops privileges or confines the VMM; no control groups
(cgroups) cap resources. It sets up no external network or dedicated account.

Pass `--state DIR` for the microVM's disk, logs, and launch record. Only `up`
creates `DIR/client.sock`, the private proxy socket clients reach with
`--remote vm:DIR`; see [Remote servers](remote.md#remote-servers). Anyone who
can open it has guest administrator access because it has no authentication.
Never expose it to other users or the network. `proxy::host` in
[proxy.rs](../crates/ev-vm/src/proxy.rs) implements the proxy.

Requests and event streams travel over vsock, a host-to-guest socket
transport. In a guest that `up` prepared, `ev vm guest-bridge` relays these
connections to `/data/state/ev.sock`, the server socket. `run` starts no bridge.

```mermaid
flowchart LR
    C["Client: --remote vm:DIR"] -->|"DIR/client.sock"| P["proxy in ev vm up"]
    P -->|"Firecracker vsock, DIR/vsock-N.sock"| B["ev vm guest-bridge"]
    B -->|"/data/state/ev.sock"| G["Guest ev server"]
```

The `up` guest server keeps journals (durable session records) and runs child
sessions itself. It does not use `ev worker`, the process the server runs
inside a pod to execute a pod session's tools; see [Pods](remote.md#pods).
It runs as root and inherits no host credentials, settings, journals, or
directories. Its only network interface is loopback.

## Requirements

Both `up` and low-level `run` require:

- Linux with read and write access to `/dev/kvm`, the Kernel-based Virtual
  Machine (KVM) device, and support for process file descriptors (`pidfd`).
- A private state directory on persistent storage, owned by you with no group
  or other permission bits, under a trusted parent. The command creates it
  with mode `0700`. Its resolved absolute path must be at most 80 bytes.

Automatic guest preparation with `up` also requires an x86_64 host and `curl`,
`ldd` (usually from `libc-bin`), Bash, and `mkfs.ext4` (from `e2fsprogs`).
Install ev using the [build instructions](../README.md#build-and-install).

An administrator can grant KVM access through the `kvm` group:

```sh
sudo usermod -aG kvm "$(id -un)"
```

Log in again so new shells pick up the group, or use `sg kvm -c 'ev vm doctor'`.
Session shells inherit the host ev server's groups. Restart the host server
after its sessions finish to run `ev vm` in a session's shell tool.
Prefer the group to `/dev/kvm` permissions, which host services can reset.
The command never invokes sudo or changes host permissions itself.

`doctor` in [image.rs](../crates/ev-vm/src/linux/image.rs) checks what `up`
needs: x86_64, KVM access, and preparation tools, not boot compatibility. It
fails on other architectures even though `run` may work.

## Quick start

```sh
ev vm doctor
ev vm up --state ./my-vm
# in another terminal, from the same directory:
ev sessions --remote vm:./my-vm
ev vm shutdown --state ./my-vm
```

`up` stays in the foreground as the supervisor: the host process that runs
Firecracker and records its exit (`run` does the same). Guest init for `up`
checks Bash and starts the server. The supervisor announces readiness after
an application programming interface (API) response with the expected version.
`up` prints the guest-session flags, `--remote vm:DIR --cwd /work`, where
`/work` is the guest's working directory.
Connection failures never start a host server or run guest work on the host.

After image preparation, readiness has a 60 s deadline. Each probe has a 2 s
timeout; the supervisor retries after a 200 ms pause following a failed probe.
It checks the deadline after failed probes, so a probe can extend the wait
past 60 s. An API-version mismatch or timeout cancels the run, kills the
VMM, and returns an error. Guest exit before readiness also fails. Inspect
`DIR/vmm-GENERATION.log`; `GENERATION` is the launch number. Image preparation
commands (downloads, `ldd`, and `mkfs.ext4`) write to `DIR/setup.log` instead.
See `managed` and `ready` in [vm.rs](../crates/ev-cli/src/vm.rs).

```mermaid
sequenceDiagram
    participant U as ev vm up
    participant F as Firecracker
    participant G as Guest ev server
    U->>U: First launch: fetch and verify assets, then prepare image
    U->>F: Boot with private root disk
    F->>G: Init checks Bash and starts server
    loop Until response, guest exit, or 60 s deadline
        U->>G: Probe API through proxy (2 s timeout)
    end
    alt Response with expected API version
        U->>U: Announce ready and connection argument
    else Timeout or API-version mismatch
        U->>F: Cancel run, kill VMM, and reap process
    else Guest exits before readiness
        U->>U: Report failure and name VMM log
    end
```

## Guest images and persistent state

`Manager::prepare_guest` in [image.rs](../crates/ev-vm/src/linux/image.rs)
fetches Firecracker 1.17.0, Linux 6.18.51, and Alpine 3.24.2 on first launch.
It checks 256-bit Secure Hash Algorithm (SHA-256) digests and fills an ext4
image with `mkfs.ext4 -d`, without mounting it or needing root. The kernel pin
is a digest from Firecracker's continuous integration bucket, not a signature.

Downloads use HTTPS only, with a 10 s connection timeout, a 120 s total
limit, and a 64 MiB size ceiling per download. The Alpine archive has ceilings
of 20,000 entries and 256 MiB expanded content. The extracted Firecracker
executable has a 32 MiB ceiling.

Image preparation copies trusted ev and Bash executables and their
`ldd`-resolved libraries, never running arbitrary image binaries on the host.
The image includes basic Alpine utilities, not a development toolchain or
every ev integration. Do not assume every host libc combination works.

The cache is `$XDG_CACHE_HOME/ev/microvm/v1`, or `$HOME/.cache/ev/microvm/v1` if
`XDG_CACHE_HOME` is unset. If both are unset, it uses `DIR/cache/ev/microvm/v1`.
Select another cache with `--cache CACHE`; it can hold the exact pinned assets.
The command creates it with mode `0700` if missing. It must be owned by you
with no group or other permission bits.

`up` gives a guest 1 virtual processor, 512 MiB of memory, and a 512 MiB
writable root disk, `DIR/rootfs.ext4`, holding identity and sessions. Restart
with `ev vm up --state DIR` to reuse that disk. It keeps the ev executable
copied at first launch, even after a host rebuild; use a new state directory
for a different build. Each launch verifies retained kernel and VMM hashes.
Restart neither reopens nor hashes the base image once the private disk
exists, so it needs no cache.

If `DIR/rootfs.ext4` is missing, ev refuses to recreate it from a fresh base
image when the launch record (`DIR/state.json`) shows completed disk
preparation, unknown disk history, or a launch in `starting` or `running`.
See [Launch phases](#status-shutdown-forced-stop-and-recovery). Only a first
disk preparation interrupted before Firecracker started permits creation
after `ev vm recover`. `Record::requires_disk` in
[linux.rs](../crates/ev-vm/src/linux.rs) makes this check.

## Low-level run with supplied assets

Supply compatible, trusted Firecracker, kernel, and bootable ext4 root image
files with independently verified SHA-256 digests. Keep them stable during
use. Replace `REPLACE_WITH_DIGEST` in this JSON with each file's actual digest:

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

`cpus` must be 1 to 32 and `memory_mib` 128 to 65536, inclusive. Unknown fields
are rejected. Asset paths must be absolute regular files with matching hashes.
The root image supplies init and services. The manifest adds a root drive and
vsock, but no network device. Vsock alone supplies neither Internet access
nor an ev protocol bridge. `run` creates no client proxy or readiness checks.

```sh
# choose a new private directory, not personal ev server state.
ev vm run --state ~/ev-vm-example --config /absolute/vm.json
```

`run` supervises Firecracker until exit. It uses `FICLONE` for an independent
copy sharing unchanged disk blocks at `DIR/rootfs.partial`, or copies bytes if
unsupported. Only a complete, synchronized copy becomes `rootfs.ext4`. Restart
requires identical settings, rechecks kernel and VMM hashes, and needs no base
image. Unlike `up`, `run` retains no boot assets. Use new state for changed
settings. A zero VMM exit alone does not prove clean filesystem shutdown.

## Status, shutdown, forced stop, and recovery

```sh
ev vm status --state DIR
ev vm shutdown --state DIR
```

`ev vm status` prints the launch record as JSON, not a live health probe.
`Phase` in [linux.rs](../crates/ev-vm/src/linux.rs) defines these values:

| `phase` | Meaning |
| --- | --- |
| `preparing` | Disk setup. Interrupted or failed setup needs `ev vm recover`. |
| `starting` | The launch is about to spawn the VMM. |
| `running` | A VMM process was spawned and recorded, not proof of guest health. |
| `exited` | VMM reaped, launch canceled after disk setup, or spawn failed. |
| `recovered` | Recovery reconciled an interrupted launch. |

A new launch refuses an existing record unless its phase is `exited` or
`recovered`. `ev vm shutdown` sends Firecracker the `SendCtrlAltDel` action for
either guest type. A supplied `run` image must handle it through its own init.
In a guest that `up` prepared, it signals guest process ID (PID) 1. Init runs
`ev stop` to request server shutdown, waits for it, stops the guest bridge,
syncs, and remounts the root read-only. It then reboots to exit Firecracker;
the pinned kernel has no poweroff device. See `shutdown` in
[linux.rs](../crates/ev-vm/src/linux.rs) and
[init.sh](../crates/ev-vm/src/linux/init.sh).

A failed graceful shutdown does not become a forced kill. If the guest's
`ev stop` fails or exceeds 30 s, or the root remount fails, the serial console
log (`DIR/vmm-GENERATION.log`) shows `EV_GUEST_SHUTDOWN_FAILED`. If the server
does not exit within 10 s after `ev stop`, it instead shows
`EV_GUEST_SHUTDOWN_FAILED_SERVER_TIMEOUT`. The guest and `up` keep running.
Inspect the log, then explicitly force termination if needed:

```sh
ev vm stop --state DIR
```

`ev vm shutdown` returns when Firecracker accepts the request (a 204 reply
within 3 s), not when the guest stops. Check the `up` supervisor's result or
`ev vm status`, and read the serial log. The guest's `EV_GUEST_SHUTDOWN_SYNCED`
report does not prove power-loss durability, and a compromised guest can forge
it. For guests that `up` prepared, a zero VMM exit without that report fails.

Both `ev vm stop` and Ctrl-C request forced termination, not graceful shutdown.
`ev vm stop` checks the host boot ID, opens a pidfd, and checks process start
time before signaling that process, never a reused PID. The supervisor reaps
its child and records the exit. `ev vm stop` neither waits nor records an
outcome; run `ev vm status` afterward.

A VMM can outlive its supervisor. A new launch refuses unresolved state even
after acquiring the exclusive lock on `DIR/lock`. `ev vm stop` can terminate
an orphan with a recorded identity. Then reconcile the state explicitly:

```sh
ev vm recover --state DIR
```

`Manager::recover` in [linux.rs](../crates/ev-vm/src/linux.rs) requires
exclusive access. It resolves pre-spawn preparation, an absent process, or a
previous host boot, but never adopts a live VMM or claims an orphan was reaped.
On the same host boot, recovery refuses a launch that reached `starting`
without recording the VMM's PID. Identify and terminate only that launch's
leftover Firecracker process, and keep the logs. Only a host reboot makes
that directory recoverable; use a new state directory until then.

Transitions synchronize temporary files before atomic rename. Never unlink
or replace the state directory or `DIR/lock` while a VMM may exist. The lock
does not protect against another process using the same account. Disks and
logs are kept; there is no automatic deletion or disk-fork command. Processor
and memory settings enforce neither aggregate budgets nor disk growth limits.

## Verification

Fixtures test supervision, not KVM boot, compatibility, or guest readiness:

```sh
cargo test -p ev-vm -- --nocapture
cargo test -p ev-cli --test vm -- --nocapture
```

The [kvm.rs](../crates/ev-vm/tests/kvm.rs) smoke test requires trusted init
that prints `EV_VM_SMOKE_READY` to serial and exits Firecracker with code 0
within 120 s (`reboot -f` under `reboot=k`). It does not test ev readiness:

```sh
EV_VM_SMOKE_CONFIG=/absolute/vm.json \
EV_VM_SMOKE_STATE=/tmp/ev-kvm-smoke-new \
cargo test -p ev-vm --test kvm -- --ignored --nocapture
```

The [vm_live.rs](../crates/ev-cli/tests/vm_live.rs) journey checks 2 guests,
requests, event streams, independent writes, cache-free restart, forced stop,
and supervisor-crash recovery without a model provider. It copies pinned
downloads from the caller's cache and fetches missing assets into its own:

```sh
cargo build --release -p ev-cli
EV_VM_TEST_BINARY="$PWD/target/release/ev" \
EV_VM_LIVE_DIR=/tmp/ev-vm-live-new \
EV_VM_LIVE_CACHE="$HOME/.cache/ev/microvm/v1" \
cargo test -p ev-cli --test vm_live -- --ignored --nocapture
```

Both tests need KVM and a new, short evidence path, kept after every run.
They are ignored by default; compilation or an ignored test is not a live pass.
