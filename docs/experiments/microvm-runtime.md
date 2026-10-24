# Rust Firecracker runtime verification

The Rust port in `ev-machine` has exercised real Firecracker 1.17.0 guests on
Linux x86_64. This is local integration evidence, not a storage benchmark or a
claim about released CLI functionality. The implementation was developed on Rust
base `2c5ef69d7dad56f7a3ba833f90a3375e9067cb9c`, using the implemented contracts in
historical Go revision `3fc68d9f13f4619e57a1ab8a98489e88244fdf55` as the parity
reference. Historical Go timings are not Rust measurements.

Read the [machine library guide](../machines.md) before embedding the runtime.
There is no detached supervisor, ev guest service/readiness, host network setup,
automatic orphan adoption, production COW binding, or session confinement.
`Runtime::close` and `terminate_orphan` forcefully terminate a VM. A synced boot
counter surviving restart does not prove recovery of unsynced writes or host
power-loss durability.

## Observed Rust assertions

The opt-in tests use disposable ext4 root/data copies and a static Rust vsock
fixture. There are no host mounts or host network changes.

| Test | Observed behavior |
| --- | --- |
| `independent_disks_dirty_restart_and_real_vsock` | Two guests booted independently. Restarting the first retained its disk identities and advanced its synced boot count from 1 to 2. The sibling remained on its first boot. A 15-byte immediate greeting and 63,000 echoed payload bytes arrived unchanged over real virtio-vsock. |
| `journal_assets_prepared_launch_and_owner_two_generations` | Canonical recipe, local asset import, prepared launch, journal and public supervisor completed two start/forced-stop generations. Disk inodes remained the same, the boot count advanced from 1 to 2, competing writers and a second journal owner were refused, both stops were unclean, no Ready was emitted, and final replay equaled the owner's recorded state. |
| `live_supervisor_death_preserves_writer_and_verified_pidfd_orphan_recovery` | An isolated subreaper killed the supervisor. The guest continued writing and both inherited disk locks remained held. Wrong start identity caused no signal. With the API socket removed, verified pidfd termination confirmed death; the harness reaped the child and independently acquired both locks. |
| `pinned_https_downloads_and_existing_cache_winner` | Rust HTTPS downloads verified the archive (7,464,385 bytes), kernel (27,882,928 bytes), and Alpine (3,701,382 bytes). A second request naming an unreachable source reused each verified published inode without network access. |

The host used kernel `7.0.0-30-generic`, Rust `1.99.1`, writable `/dev/kvm`, one
vCPU and 128 MiB RAM per guest, a 128 MiB synthetic root, and a 64 MiB data disk.
The guest fixture was verified as a static-pie GNU/Linux x86_64 ELF. The initial
local fixture root had SHA-256
`5386a0ed17e92d5d103d9ef8360fda52c4a280f2e08cf0eadd38fde42192f822`.
That digest identifies the generated local fixture, not a reproducible upstream
image or a distribution pin; rebuilding includes filesystem metadata changes.

## Deterministic coverage

The ordinary suite needs no KVM, external network, personal credentials, or Go.
It compiles a small std-only Rust subprocess fixture with the configured `rustc`.
It covers:

- Pure machine admission, strict codecs, immutable storage, operation/generation
  fences, late Started during Stop, and separately implemented pure Ready.
- Exclusive journal publication/locking, read-only torn-tail status, explicit
  writable recovery, corruption and bounds, write/sync uncertainty, stop reserve,
  and releasing journal ownership despite a transient fork descriptor copy.
- Canonical recipes, concurrent no-replacement publication, retained corrupt
  winners, local imports, offset preservation, TLS download bounds/digests,
  cancellation, redacted diagnostics, restrictive redirects and redirect loops.
  A subprocess test holds the shared cache flock before releasing four importers.
- Retained directories/assets, missing/replaced storage refusal, disk contention,
  bound launch configuration, pinned executable/kernel, deterministic descriptor
  mapping, regular-file logs, failed-start reap, concurrent forced close, executor
  loss, and nonrecursive cleanup retaining unknown files.
- Exact vsock acknowledgements, rejected invalid ports, cancellation, and guest
  byte preservation. A separate descriptor oracle proves shared offsets/flocks
  and parent CLOEXEC isolation, including abrupt launcher death.
- Boot/start/executable/argv/cwd/disk recovery evidence; unlocked descriptors and
  another open description's locks cannot authorize pidfd signaling.
- Bounded owner commands, responsive status during blocked sync, durable-before-
  launch/kill, canceled callers/close waits, late/stale runtime reap, failed Started
  sync retention, emergency close, verification failure, diagnostic reserve, and
  constructor rejection without an active Tokio executor.

Two port defects have discriminating failing-before/passing-after regressions:
constructing an owner outside Tokio previously panicked after starting its writer;
and journal close previously left a shared description's flock active, allowing
parallel fork activity to make immediate recovery spuriously report Locked.
Journal close/drop now explicitly unlocks. Runtime disk descriptions deliberately
do **not** explicitly unlock, preserving the live-child writer fence.

Run from the repository root:

```sh
cargo test -p ev-machine -p ev-protocol -- --nocapture
cargo fmt --all -- --check
cargo clippy -p ev-machine -p ev-protocol --all-targets -- -D warnings
sh scripts/check-crates.sh
make docs-check
```

## Verified upstream inputs

Live tests check these pins before executing the VMM. The fixture script checks
Alpine before extraction. Mutable URLs are not accepted as content identities.

| Input | SHA-256 |
| --- | --- |
| Firecracker 1.17.0 archive | `06094a1108ae9e82aa4c23a775aa92758f53f1175d422270d9d6162cb9ade558` |
| Extracted Firecracker executable | `99ad0f5cd0514a88aad0e9ae8cfdb3cc3b4ab9d190e1194602406c786b5de7a5` |
| Linux 6.18.51 kernel | `946e164b5a50675341a5d0a6ac2b516711806267ed0c73e17c6289c97aad81ea` |
| Alpine 3.24.2 minirootfs | `c5ca053cfe1d85c5b96dff8b9bc57045f7f184a30ffb6b65776409ca90388677` |

## Reproduce live checks

Use an explicitly disposable Linux x86_64 environment with user access to KVM,
Rust, a C linker supporting GNU static-pie, curl, tar, and `mkfs.ext4`. These
commands download executable assets and boot guests. Do not point them at shared
state or an installed ev service. Use new private directories; fixture preparation
refuses an existing output directory. Keep the downloaded artifacts local.

```sh
mkdir -m 700 /tmp/ev-rust-microvm-assets
curl -fL --output /tmp/ev-rust-microvm-assets/firecracker.tgz \
  https://github.com/firecracker-microvm/firecracker/releases/download/v1.17.0/firecracker-v1.17.0-x86_64.tgz
curl -fL --output /tmp/ev-rust-microvm-assets/vmlinux \
  https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261008-40f3a4819490-0/x86_64/vmlinux-6.18.51
curl -fL --output /tmp/ev-rust-microvm-assets/alpine.tar.gz \
  https://dl-cdn.alpinelinux.org/alpine/v3.24/releases/x86_64/alpine-minirootfs-3.24.2-x86_64.tar.gz
printf '%s  %s\n' \
  06094a1108ae9e82aa4c23a775aa92758f53f1175d422270d9d6162cb9ade558 \
  /tmp/ev-rust-microvm-assets/firecracker.tgz | sha256sum -c -
tar -xzf /tmp/ev-rust-microvm-assets/firecracker.tgz \
  -C /tmp/ev-rust-microvm-assets \
  release-v1.17.0-x86_64/firecracker-v1.17.0-x86_64
sh scripts/microvm-fixture.sh \
  /tmp/ev-rust-microvm-assets /tmp/ev-rust-microvm-fixture
export EV_MICROVM_ASSETS=/tmp/ev-rust-microvm-assets
export EV_MICROVM_ROOTFS=/tmp/ev-rust-microvm-fixture/rootfs.ext4
cargo test -p ev-machine --test live_linux -- --ignored --nocapture
EV_MICROVM_LIVE_RECOVERY=1 \
  cargo test -p ev-machine --test live_recovery -- --nocapture
```

`live_linux` also contains `pinned_https_downloads_and_existing_cache_winner`,
which deliberately downloads the archive, kernel and Alpine pins through the Rust
cache and then verifies reuse of the same published inode without contacting an
unreachable source. Default tests leave these live cases ignored and print an
explicit skip for recovery unless `EV_MICROVM_LIVE_RECOVERY=1` is set.

Guest mount commands run inside the disposable guest only. The generated Rust
vsock service is test data, not ev's guest service. Do not use host write-half-close
to frame requests: Firecracker 1.17.0 maps host EOF to full guest shutdown. Tests
read known lengths before closing the connection.

## Evidence boundary

This page covers the machine core only. The separately owned containerd COW
experiment is not evidence for this runtime, nor are historical Go benchmarks.
No cross-OS execution, host reboot/power-loss recovery, hostile same-UID mutation,
production guest protocol, detached supervisor reconnect, enrollment, host TAP,
or automatic storage reclamation has been verified here. Full workspace gates and
independent implementation review remain separate from the focused local checks.
