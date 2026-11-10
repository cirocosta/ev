# MicroVMs

`ev vm` runs a Firecracker microVM on a Linux host and supervises it. A
microVM is a small virtual machine that boots a Linux kernel under KVM, the
kernel's virtualization interface. With `ev vm up`, the guest runs its own
ev server, and you reach it from the host with `--remote vm:DIR`. Use it
when you want sessions whose tools run inside a virtual machine instead of
in your account.

```sh
ev vm doctor                       # check KVM access and setup tools
mkdir -p ~/vm                      # the parent of the state directory
ev vm up --state ~/vm/one          # blocks while the VM runs
```

ev creates the state directory itself, but not its parent.

From a second terminal, once the first prints `ev vm: guest ready`:

```sh
ev sessions --remote vm:$HOME/vm/one   # talk to the guest's ev server
ev vm shutdown --state ~/vm/one    # ask the guest to stop cleanly
```

**The guest starts with no network device and none of the host's
credentials, settings, or journals.** The Firecracker configuration that ev
writes has a root disk and one vsock device, and the guest's init script
brings up only the loopback interface. `ev vm up` says so when the guest is
ready: `no host credentials or network were inherited`. The CLI also does
not send your shell's environment variables to the guest. A session in the
guest therefore has no route to a model provider, and ev does not set one
up for you: you can create sessions, list them, and read and write the
guest's files, but a prompt cannot get a model's answer.

**The guest's ev server treats every connection through `client.sock` as a
local caller, with no restrictions.** The state directory's mode `0700`
is what limits `client.sock` to your account.

## Requirements

`ev vm` works only on Linux; on other systems every subcommand fails with
`native VMs require Linux and KVM`. `ev vm doctor` checks the rest and
changes nothing on the host:

| Check | Why |
| --- | --- |
| x86_64 host | `ev vm up` prepares guests for Linux x86_64 only; otherwise `automatic guest preparation currently supports Linux x86_64 only` |
| Read and write access to `/dev/kvm` | Firecracker needs KVM |
| `curl` | downloads the pinned boot assets |
| `ldd` | finds the libraries that `ev` and `bash` need in the guest |
| `mkfs.ext4` | builds the guest disk image |
| `bash` | copied into the guest as its shell |

When `/dev/kvm` cannot be opened, the error tells you to ask an
administrator to add your account to the `kvm` group and then log in again.
ev never changes host permissions itself. A missing tool is reported as
`missing NAME; install curl, bash, libc-bin, and e2fsprogs for guest
preparation`.

## How it works

```mermaid
flowchart LR
    C["ev --remote vm:DIR"] -->|"DIR/client.sock"| P["ev vm up"]
    P -->|"vsock port 8000"| B["guest: ev vm guest-bridge"]
    B -->|"/data/state/ev.sock"| S["guest: ev serve"]
    P -->|supervises| F["Firecracker"]
```

`ev vm up` and `ev vm run` both stay in the foreground until the Firecracker
process, also called the virtual machine monitor (VMM), exits. They then
print the final state record as JSON. If the VMM's exit code is not 0, the
command fails with `VMM did not exit successfully; inspect retained state
and logs`.

`ev vm up` does the following:

1. Takes an exclusive lock on the state directory.
2. On first use, downloads Firecracker v1.17.0, a Linux 6.18.51 kernel,
   and the Alpine Linux 3.24.2 minimal root file system into the cache
   directory, over HTTPS with `curl`. Each download has a pinned SHA-256
   in [image.rs](../crates/ev-vm/src/linux/image.rs) and is refused if it
   does not match. A download may be at most 64 MiB and take 2 minutes.
3. Builds a 512 MiB ext4 base image that holds the Alpine files, the `ev`
   executable that is running the command, the host's `bash`, and the
   shared libraries both need.
4. Copies the base image to `rootfs.ext4` in the state directory. This
   private disk persists between runs.
5. Starts Firecracker with 1 CPU and 512 MiB of memory.
6. Listens on `client.sock` in the state directory and relays each
   connection to the guest over vsock. At most 32 connections are relayed
   at a time.
7. Waits up to 60 seconds for the guest's ev server to answer, then prints
   how to connect: `--remote vm:DIR --cwd /work`.

The guest keeps the `ev` executable that prepared its state directory. If
you upgrade ev on the host to a build with another API version, the next
`ev vm up` on that directory fails with `guest speaks API N, expected M`.
Use a new state directory for the new build.

| Message | Cause |
| --- | --- |
| `PATH must be private, owned, and not linked` | The state or cache directory, or a file in it, is not yours alone. A directory that you made with `mkdir` usually needs `chmod 700`. |
| `VM state is already owned: ...` | Another `ev vm up`, `run`, or `recover` holds the state directory. |
| `guest setup command failed: ...` | A download or `mkfs.ext4` failed or ran for more than 3 minutes; `setup.log` has its output. |
| `cached NAME SHA-256 mismatch; move it aside before retrying` | A file in the cache directory is damaged. |
| `guest ev readiness timed out; inspect retained VMM log` | The guest's server did not answer in 60 seconds; read `vmm-N.log`. |
| `guest exited before its ev server became ready; inspect VMM log` | The guest stopped during boot. |

Inside the guest, the init script starts `ev serve --tailscale=false` in
`/work`, with state in `/data/state` and configuration in `/data/home`.
Both are on the private disk, so sessions survive a clean shutdown and the
next `ev vm up` on the same state directory.

`ev vm run` skips steps 2, 3, 6, and 7. It boots the kernel and root file
system that your config file names, and it does not create `client.sock`.
Use it for a guest that you built yourself.

## Commands

| Command | What it does |
| --- | --- |
| `ev vm doctor` | Checks the requirements above. |
| `ev vm up --state DIR [--cache DIR]` | Prepares the ev guest if needed, boots it, and supervises it. |
| `ev vm run --state DIR --config FILE` | Boots a guest from your own config file and supervises it. |
| `ev vm status --state DIR` | Prints the state record as JSON. |
| `ev vm shutdown --state DIR` | Asks the guest to shut down. |
| `ev vm stop --state DIR` | Kills the VMM. |
| `ev vm recover --state DIR` | Resolves a launch whose supervisor died. |

`--cache` defaults to `$XDG_CACHE_HOME/ev/microvm/v1`, or
`~/.cache/ev/microvm/v1` when `XDG_CACHE_HOME` is not set.

### Stopping a VM

`ev vm shutdown` sends Ctrl-Alt-Del to the guest through Firecracker's API
socket and returns when Firecracker acknowledges the request. It prints
`guest shutdown requested; inspect status for the eventual outcome`. In an
`ev vm up` guest, the init script then stops the ev server, syncs the disk,
remounts it read-only, and reboots, which makes Firecracker exit. The
supervising `ev vm up` reports an error if the VMM exits with code 0 but
the guest never logged that synchronized shutdown: `guest exited without
a synchronized shutdown report; inspect its VMM log`. When no VMM of the
state directory is alive, `ev vm shutdown` fails with `no recorded live VM
to shut down`.

**`ev vm stop` and Ctrl-C in the supervising terminal kill the VMM without
telling the guest. Data that the guest had not written to disk is lost.**
Prefer `ev vm shutdown`. After a kill, the supervising command prints the
state record with `exit_code` set to `null` and fails with the `VMM did
not exit successfully` message above.

### Recovering an interrupted launch

If the supervising process dies, for example because the host restarted,
the state record stays in a non-final phase and the next launch
fails with `unresolved VM launch; inspect status and recover before reuse`.
Run `ev vm recover --state DIR`. It marks the launch `recovered` only when
the recorded VMM process is gone. If the VMM is still alive, it fails with
`recorded VMM is still alive; stop it before recovery`; run `ev vm stop`
first.

## State directory

One state directory holds one VM. ev creates it with mode `0700` and
refuses a directory, or a file in it, that another account owns or that
group or others can access. Its canonical path must be at most 80 bytes,
because Unix socket paths are short.

| File | Content |
| --- | --- |
| `lock` | Held by the supervising process; a second one fails with `VM state is already owned`. |
| `state.json` | The state record that `ev vm status` prints. |
| `rootfs.ext4` | The guest's private, persistent root disk. |
| `guest.json` | The config that `ev vm up` prepared; reused on later runs. |
| `boot/` | Copies of the Firecracker binary and kernel that `ev vm up` uses. |
| `firecracker.json` | The Firecracker configuration of the latest launch. |
| `vmm-N.log` | Firecracker and guest console output of launch `N`. |
| `api-N.sock`, `vsock-N.sock` | Firecracker's API and vsock sockets of launch `N`. |
| `client.sock` | The socket that `--remote vm:DIR` connects to (`ev vm up` only). |
| `setup.log` | Output of the last download or image build command. |

The state record has these fields:

| Field | Meaning |
| --- | --- |
| `generation` | Launch number, starting at 1. |
| `phase` | `preparing`, `starting`, `running`, `exited`, or `recovered`. |
| `boot_id` | The host boot during which the launch started. |
| `pid`, `start_ticks` | Identity of the VMM process, when one started. |
| `exit_code` | The VMM's exit code, when it exited with one. |
| `disk_prepared` | Whether the launch had, or created, the private disk. |
| `config` | The config the launch used. |

A state directory is tied to its config. A launch with a different config
fails with `VM configuration differs from its retained disk; use a new
state directory`. A directory that `ev vm run` used cannot be passed to
`ev vm up`. If `rootfs.ext4` is missing after an earlier launch prepared
it, ev refuses to replace it with a fresh copy of the base image.

## Config file for `ev vm run`

The file is JSON. Every field is required, and unknown fields are refused.

```json
{
  "firecracker": {
    "path": "/opt/firecracker/firecracker",
    "sha256": "<64 lowercase hexadecimal characters>"
  },
  "kernel": {
    "path": "/opt/firecracker/vmlinux",
    "sha256": "<64 lowercase hexadecimal characters>"
  },
  "rootfs": {
    "path": "/opt/firecracker/rootfs.ext4",
    "sha256": "<64 lowercase hexadecimal characters>"
  },
  "cpus": 2,
  "memory_mib": 1024,
  "boot_args": "console=ttyS0 reboot=k panic=1 pci=off root=/dev/vda rw init=/init"
}
```

| Field | Rule |
| --- | --- |
| `firecracker`, `kernel`, `rootfs` | Each has an absolute `path` to a regular file and that file's `sha256`. |
| `cpus` | 1 to 32. |
| `memory_mib` | 128 to 65536. |
| `boot_args` | The kernel command line. The guest's init must mount the root disk and start its services. |

ev hashes the Firecracker binary and the kernel before every launch, and
the root file system only when it must create the private disk. A mismatch
fails with `asset SHA-256 mismatch: PATH`. `rootfs` is a base image: ev
copies it once to `rootfs.ext4` in the state directory and boots the copy
read-write, so the guest never changes your file.

ev starts Firecracker with an empty environment and attaches the root disk
and a vsock device with guest context ID 3. It attaches no network device.

## Related

- [Remote work](remote.md): other places to run a session's tools.
- [Sessions](sessions.md): the session flags used with `--remote`.
- [linux.rs](../crates/ev-vm/src/linux.rs): state record and VMM
  supervision.
- [image.rs](../crates/ev-vm/src/linux/image.rs): guest image preparation.
- [vm.rs](../crates/ev-cli/src/vm.rs): the `ev vm` command.
