use super::{Generation, Launch, Pool, sync_dir};
use crate::linux::{
    Asset, Config, Result, check_cancelled, check_kvm, copy_chunks, manifest, validate_geometry,
};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{Read as _, Seek as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

const BWRAP: &str = "/usr/bin/bwrap";
const MAX_VMM: u64 = 64 << 20;
const MAX_KERNEL: u64 = 256 << 20;
const SOCKET: &str = "socket/vsock";

impl Pool {
    /// Boot a copy of a trusted, administrator-prepared offline image. This
    /// returns after launch submission, not after guest or worker readiness.
    pub fn launch_vm(
        &self,
        config: &Config,
        disk_bytes: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Generation> {
        check_cancelled(cancelled)?;
        check_kvm()?;
        validate_geometry(config)?;
        if !Path::new(BWRAP).is_file() {
            return Err("microVM pool requires bubblewrap at /usr/bin/bwrap".into());
        }
        if config
            .boot_args
            .split_ascii_whitespace()
            .any(|arg| arg.starts_with(super::wire::BOOT_KEY))
        {
            return Err("microVM boot arguments must not supply a generation".into());
        }
        self.launch(|generation, root| prepare(config, disk_bytes, generation, root, cancelled))
    }

    pub fn vsock_path(&self, generation: &Generation) -> PathBuf {
        self.root.join(generation.name()).join(SOCKET)
    }
}

fn prepare(
    config: &Config,
    disk_bytes: u64,
    generation: &Generation,
    root: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<Launch> {
    // The VMM binds at a short path inside the sandbox; the host must be
    // able to connect through the corresponding generation directory.
    if root.join(SOCKET).as_os_str().as_encoded_bytes().len() >= 108 {
        return Err("microVM socket path too long; use a shorter pool ledger path".into());
    }
    for (name, asset, max, mode) in [
        ("firecracker", &config.firecracker, MAX_VMM, 0o500),
        ("kernel", &config.kernel, MAX_KERNEL, 0o400),
        ("rootfs", &config.rootfs, disk_bytes, 0o600),
    ] {
        copy_pinned(asset, &root.join(name), max, mode, cancelled)?;
    }
    fs::create_dir(root.join("socket"))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(root.join("config"))?;
    let mut boot = config.clone();
    write!(
        boot.boot_args,
        " {}{}",
        super::wire::BOOT_KEY,
        generation.name()
    )?;
    serde_json::to_writer(
        &mut file,
        &manifest(
            &boot,
            Path::new("/kernel"),
            Path::new("/rootfs"),
            Path::new("/socket/vsock"),
        ),
    )?;
    file.sync_all()?;
    sync_dir(root)?;
    check_cancelled(cancelled)?;

    // No host runtime filesystem, network, API socket, home, or environment.
    // Only the disk and vsock directory are writable bind mounts.
    let mut args = [
        "--unshare-all",
        "--die-with-parent",
        "--clearenv",
        "--cap-drop",
        "ALL",
        "--dev",
        "/dev",
        "--dev-bind",
        "/dev/kvm",
        "/dev/kvm",
    ]
    .map(std::ffi::OsString::from)
    .to_vec();
    for (flag, name, dest) in [
        ("--ro-bind", "firecracker", "/firecracker"),
        ("--ro-bind", "kernel", "/kernel"),
        ("--ro-bind", "config", "/config"),
        ("--bind", "rootfs", "/rootfs"),
        ("--bind", "socket", "/socket"),
    ] {
        args.extend([flag.into(), root.join(name).into_os_string(), dest.into()]);
    }
    args.extend(
        [
            "--remount-ro",
            "/",
            "--",
            "/firecracker",
            "--no-api",
            "--config-file",
            "/config",
        ]
        .map(std::ffi::OsString::from),
    );
    Ok(Launch {
        program: BWRAP.into(),
        args,
    })
}

fn copy_pinned(
    asset: &Asset,
    dest: &Path,
    limit: u64,
    mode: u32,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    check_cancelled(cancelled)?;
    if !asset.path.is_absolute() || limit == 0 {
        return Err("microVM needs absolute asset paths and positive byte limits".into());
    }
    let input = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(&asset.path)
        .map_err(|err| {
            format!(
                "cannot open pinned microVM asset {}: {err}",
                asset.path.display()
            )
        })?;
    let metadata = input.metadata()?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(format!(
            "microVM asset must be a regular file within {limit} bytes: {}",
            asset.path.display()
        )
        .into());
    }
    let mut output = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(dest)?;
    if rustix::fs::ioctl_ficlone(&output, &input).is_err() {
        copy_chunks(
            &mut input.take(limit.saturating_add(1)),
            &mut output,
            cancelled,
        )?;
    }
    if output.metadata()?.len() > limit {
        return Err(format!(
            "pinned microVM asset grew past its {limit}-byte limit: {}",
            asset.path.display()
        )
        .into());
    }
    output.rewind()?;
    let mut digest = Sha256::new();
    copy_chunks(&mut output, &mut digest, cancelled)?;
    if format!("{:x}", digest.finalize()) != asset.sha256 {
        return Err(format!(
            "pinned microVM asset SHA-256 mismatch: {}",
            asset.path.display()
        )
        .into());
    }
    output.sync_all()?;
    Ok(())
}
