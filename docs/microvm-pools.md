# Named MicroVM pools

The named MicroVM pool moves tools and their workspace to a guest. The
selected Linux EV server retains the session, approvals, model calls, and
volume. It is not the same as `--remote vm:DIR`; the Mac needs only the EV
client and an ordinary authenticated remote connection to the Linux server.

**Administrator setup.** Use Linux x86-64, hardware virtualization, writable
`/dev/kvm` for the EV service account, a systemd user manager with cgroup v2,
and bubblewrap. If KVM access is denied, correct the service account's KVM
group membership and restart that account's EV server; EV does not edit
permissions. Use separately prepared, trusted offline pinned assets. The
ext4 image must boot the matching Linux `ev` binary as a root supervisor,
not a guest API server. Before executing `ev worker microvm-supervisor`:

- Mount procfs at `/proc` so the worker can read the Firecracker-injected
  generation from `/proc/cmdline`. Do not supply a generation in boot arguments.
- Create or mount a writable `/data`. The base image must not already contain
  `/data/ev-microvm`: the supervisor creates its own workspace and tool socket.
- Mount writable unified cgroup v2 at `/sys/fs/cgroup`. A newly created child
  cgroup there must expose a writable `cgroup.kill`; the supervisor requires
  it to fence the worker before final export.
- Use a guest kernel with working virtio-vsock support. Verify the supervisor
  can bind its vsock listener and complete the host readiness handshake; no
  guest TCP listener or network is required.
- Make the guest `ev` binary world-executable (mode 0755). Tools run as
  UID 1000, not as the root supervisor.
- Name the supervisor's init script in `boot_args` with `init=` unless it
  is `/sbin/init`. Without an initramfs, the kernel does not look for `/init`.

An `ev vm up` image starts a guest server instead and is incompatible
as-is.

On the Linux host, build the same pilot commit as the Mac client with
`cargo build --locked --release -p ev-cli`. Use a dedicated short
`EV_STATE` and separate `EV_HOME`; do not use your normal daemon state or
provider credentials for the first run. Each guest's socket,
`$EV_STATE/mv/NAME/ev-microvm-<32 hex digits>/socket/vsock`, must stay
under 108 bytes; otherwise readiness reports `microVM socket path too
long`. Place this example in
`${EV_HOME}/settings.json` alongside the approved provider fixture's
settings. Replace each path and hash with the actual asset data from
`sha256sum` (the placeholders are deliberately invalid). Agent/network
shell access to the host is not needed:

```json
{
  "compute": {
    "pilot": {
      "provider": "microvm",
      "explicit": true,
      "idle": "10s",
      "microvm": {
        "version": 1,
        "worker_version": 2,
        "slots": 1,
        "disk_bytes": 1073741824,
        "vm": {
          "cpus": 1,
          "memory_mib": 256,
          "boot_args": "console=ttyS0 reboot=k panic=1 pci=off root=/dev/vda rw init=/init",
          "firecracker": {"path": "/opt/pilot/firecracker", "sha256": "<sha256>"},
          "kernel": {"path": "/opt/pilot/vmlinux", "sha256": "<sha256>"},
          "rootfs": {"path": "/opt/pilot/supervisor.ext4", "sha256": "<sha256>"}
        }
      }
    }
  }
}
```

Start the isolated `ev serve` with the intended authenticated remote
listener. On the Linux host, with the same `EV_STATE`, run
`ev compute --refresh` and resolve any KVM/asset errors first; a token or
tailnet remote refuses the listing with `perform this operation on the
executing machine`. The readiness check does not reserve a slot.
From a small scratch checkout that includes a devcontainer image hint:

1. `ev --remote NAME --pod pilot` (or `--on pilot`) creates the session.
   Through the synthetic provider, approve a tool that writes
   `pilot-proof.txt` in the guest workspace and returns its contents.
2. Positively confirm the first guest owns the only slot and is not idle:
   hold a fixture-controlled approved tool call open in that generation,
   and wait for the fixture to signal it has started. While it is still
   held, attempt a second session with a different ID. It must refuse with
   the capacity error and run no tool on either guest or host. Release the
   first tool only after the capacity result. Separately, explicit `--image not-supported` must be rejected; the
   checkout's devcontainer hint does not replace the administrator's image.
3. Leave the first session idle beyond its configured timeout, confirm EV
   reaped that generation, then `ev resume ID --remote NAME` (or, without
   a terminal, `ev ask --id ID --remote NAME PROMPT`). A second
   approved tool must read back the same bytes from a fresh generation.
4. `ev close ID --remote NAME`. On the Linux server inspect the session's
   committed volume and verify the bytes in `pilot-proof.txt`. Record
   boot-to-ready, import, first successful tool, and export separately.

**Separate restart control.** After the successful remote journey, start a
fresh session on the isolated pilot daemon and write a second sentinel. Hold
its admitted generation so it cannot idle away. Stop the EV daemon (not its
systemd user manager), remove the pool entry or change its pins, and restart
EV with the same state, account, and user manager. Confirm that a fresh
request cannot start a replacement using the removed or changed definition.
Close the original session and verify its second sentinel in the committed
server volume and that cleanup releases the original generation's slot.
A successful restart control does not replace the authenticated remote smoke
above.

If every slot is occupied, a new session's setup attempt fails. Session
GET and list still report `provisioning`, with `provisioning.error.code`
set to `pool_capacity`. Use that code to distinguish refusal from pending
setup; show `provisioning.error.message` for details. Once a slot frees up,
retry with the same session ID (`--id`); successful setup clears the error.

A pool cannot be selected by labels or used as a default. No arbitrary OCI
images, guest network, or direct `ev pod ID` login. The CLI refuses pool
logins locally; there is no server-side login check. Older clients that
lack this guard are unsupported for MicroVM pools. Do not delete or rename
the private state while it owns guests. To change pinned assets or slot
geometry use a new named pool; removing old settings stops fresh admission,
not final export and cleanup of an already owned generation. The server
admits new sessions only with settings it accepted at startup, so restart
it after restoring or correcting an entry. While the server cannot open a
recorded pool's ledger, even `ev close --discard-workspace` fails for its
sessions rather than abandoning a guest.

For the existing Linux-only acceptance fixture, point
`EV_MICROVM_WORKER_CONFIG` at the pinned VM configuration and run
`cargo test -p ev-session --lib pods::tests::microvm -- --ignored --nocapture --test-threads=1`.
This does not replace the authenticated macOS-to-Linux journey above.

## Related

- [Remote work](remote.md): pods, compute pools, and remote servers.
- [MicroVMs](microvms.md): the `ev vm` Firecracker lifecycle, a different feature.
- [microvm.rs](../crates/ev-session/src/pods/microvm.rs): the pool's worker adapter.
- [microvm_startup.rs](../crates/ev-session/src/pods/microvm_startup.rs): startup ownership and admission pins.
