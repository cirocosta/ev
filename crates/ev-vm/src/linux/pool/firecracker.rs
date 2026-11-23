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
        launch_prerequisites(config)?;
        self.launch(|generation, root| prepare(config, disk_bytes, generation, root, cancelled))
    }

    /// Bind the slot to a session before submitting its VMM to systemd.
    pub fn launch_session_vm(
        &self,
        session: &str,
        config: &Config,
        disk_bytes: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Generation> {
        check_cancelled(cancelled)?;
        launch_prerequisites(config)?;
        super::wire::check_session_name(session)?;
        self.launch(|generation, root| {
            super::wire::durable_file(root, "session", session.as_bytes())?;
            prepare(config, disk_bytes, generation, root, cancelled)
        })
    }

    /// Probe launch prerequisites without reserving a slot. Launch still
    /// verifies the exact copies it will give the VMM, after reserving capacity.
    pub fn check_vm(&self, config: &Config, disk_bytes: u64) -> Result<()> {
        launch_prerequisites(config)?;
        if self
            .root
            .join("ev-microvm-00000000000000000000000000000000")
            .join(SOCKET)
            .as_os_str()
            .as_encoded_bytes()
            .len()
            >= 108
        {
            return Err("microVM socket path too long; use a shorter pool ledger path".into());
        }
        check_assets(config, disk_bytes)
    }

    pub fn vsock_path(&self, generation: &Generation) -> PathBuf {
        self.root.join(generation.name()).join(SOCKET)
    }
}

fn launch_prerequisites(config: &Config) -> Result<()> {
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
    Ok(())
}

fn check_assets(config: &Config, disk_bytes: u64) -> Result<()> {
    for (asset, limit) in [
        (&config.firecracker, MAX_VMM),
        (&config.kernel, MAX_KERNEL),
        (&config.rootfs, disk_bytes),
    ] {
        // Inspect the opened file, but leave content verification to the
        // cancellable preparation of the reserved generation.
        open_asset(asset, limit)?;
    }
    Ok(())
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
    let input = open_asset(asset, limit)?;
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
    verify_digest(asset, &mut output, cancelled)?;
    output.sync_all()?;
    Ok(())
}

fn open_asset(asset: &Asset, limit: u64) -> Result<fs::File> {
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
    Ok(input)
}

fn verify_digest(
    asset: &Asset,
    input: &mut impl std::io::Read,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let mut digest = Sha256::new();
    copy_chunks(input, &mut digest, cancelled)?;
    if format!("{:x}", digest.finalize()) != asset.sha256 {
        return Err(format!(
            "pinned microVM asset SHA-256 mismatch: {}",
            asset.path.display()
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_checks_shape_but_launch_verifies_contents() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("asset");
        let asset = Asset {
            path: path.clone(),
            sha256: format!("{:x}", Sha256::digest(b"pin")),
        };
        let config = Config {
            firecracker: asset.clone(),
            kernel: asset.clone(),
            rootfs: asset,
            cpus: 1,
            memory_mib: 512,
            boot_args: String::new(),
        };
        let missing = check_assets(&config, 3).unwrap_err().to_string();
        assert!(
            missing.contains("cannot open pinned microVM asset"),
            "{missing}"
        );
        fs::write(&path, b"pin").unwrap();
        check_assets(&config, 3).unwrap();
        assert!(
            check_assets(&config, 2)
                .unwrap_err()
                .to_string()
                .contains("within 2 bytes")
        );
        fs::write(&path, b"bad").unwrap();
        check_assets(&config, 3).unwrap();
        assert!(
            copy_pinned(&config.rootfs, &temp.path().join("copy"), 3, 0o600, &|| {
                false
            })
            .unwrap_err()
            .to_string()
            .contains("SHA-256 mismatch")
        );
    }
}
