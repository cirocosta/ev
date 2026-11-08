//! pinned boot assets and a minimal local ev guest image.
use super::{
    Asset, Config, Manager, Result, check_cancelled, check_private, copy_chunks, private_file,
    terminal, wait_child,
};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write as _};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

const FC_ARCHIVE: (&str, &str, &str) = (
    "firecracker.tgz",
    "https://github.com/firecracker-microvm/firecracker/releases/download/v1.17.0/firecracker-v1.17.0-x86_64.tgz",
    "06094a1108ae9e82aa4c23a775aa92758f53f1175d422270d9d6162cb9ade558",
);
const KERNEL: (&str, &str, &str) = (
    "vmlinux",
    "https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261008-40f3a4819490-0/x86_64/vmlinux-6.18.51",
    "946e164b5a50675341a5d0a6ac2b516711806267ed0c73e17c6289c97aad81ea",
);
const ALPINE: (&str, &str, &str) = (
    "alpine.tar.gz",
    "https://dl-cdn.alpinelinux.org/alpine/v3.24/releases/x86_64/alpine-minirootfs-3.24.2-x86_64.tar.gz",
    "c5ca053cfe1d85c5b96dff8b9bc57045f7f184a30ffb6b65776409ca90388677",
);
const FC_DIGEST: &str = "99ad0f5cd0514a88aad0e9ae8cfdb3cc3b4ab9d190e1194602406c786b5de7a5";
const INIT: &str = include_str!("init.sh");

fn tool(name: &str) -> Result<PathBuf> {
    tool_from_path(name, &std::env::var_os("PATH").unwrap_or_default())
}

fn tool_from_path(name: &str, path: &std::ffi::OsStr) -> Result<PathBuf> {
    std::env::split_paths(path)
        .chain(["/usr/sbin", "/usr/bin", "/sbin", "/bin"].map(PathBuf::from))
        .map(|dir| dir.join(name))
        .find(|path| path.is_file() && fs::metadata(path).is_ok_and(|m| m.mode() & 0o111 != 0))
        .ok_or_else(|| {
            format!(
                "missing {name}; install curl, bash, libc-bin, and e2fsprogs for guest preparation"
            )
            .into()
        })
}

/// Check actual process access, without changing groups or invoking sudo.
pub fn doctor() -> Result<()> {
    if std::env::consts::ARCH != "x86_64" {
        return Err("automatic guest preparation currently supports Linux x86_64 only".into());
    }
    check_kvm()?;
    for name in ["curl", "ldd", "mkfs.ext4", "bash"] {
        tool(name)?;
    }
    Ok(())
}

pub fn check_kvm() -> Result<()> {
    OpenOptions::new().read(true).write(true).open("/dev/kvm").map_err(|e| format!(
        "cannot open /dev/kvm: {e}; ask an administrator to add your account to the kvm group, then log in again or restart the ev server so its process inherits that group; ev never changes host permissions automatically"
    ))?;
    Ok(())
}

fn digest(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<String> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err("guest asset must be a regular file".into());
    }
    let mut hasher = Sha256::new();
    copy_chunks(&mut file, &mut hasher, cancelled)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn command(command: &mut Command, log: &Path, cancelled: &dyn Fn() -> bool) -> Result<String> {
    check_cancelled(cancelled)?;
    let output = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(log)?;
    let mut child = command
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .spawn()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(180);
    let status = wait_child(&mut child, &|| {
        cancelled() || std::time::Instant::now() >= deadline
    })?;
    check_cancelled(cancelled)?;
    let mut text = String::new();
    File::open(log)?.take(65_537).read_to_string(&mut text)?;
    if text.len() > 65_536 {
        return Err("setup output exceeded 64 KiB; inspect retained setup log".into());
    }
    if !status.success() {
        return Err(format!("guest setup command failed: {status}: {text}").into());
    }
    Ok(text)
}

fn fetch(
    cache: &Path,
    asset: (&str, &str, &str),
    log: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<PathBuf> {
    let (name, url, expected) = asset;
    let path = cache.join(name);
    if path.try_exists()? {
        if digest(&path, cancelled)? != expected {
            return Err(
                format!("cached {name} SHA-256 mismatch; move it aside before retrying").into(),
            );
        }
        return Ok(path);
    }
    // a closed stderr must not panic a download.
    let _ = writeln!(io::stderr(), "ev vm: downloading {name}");
    let pending = tempfile::NamedTempFile::new_in(cache)?;
    command(
        Command::new(tool("curl")?)
            .args([
                "--disable",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--connect-timeout",
                "10",
                "--max-time",
                "120",
                "--max-filesize",
                "67108864",
                "--output",
            ])
            .arg(pending.path())
            .arg(url),
        log,
        cancelled,
    )?;
    if digest(pending.path(), cancelled)? != expected {
        return Err(format!("downloaded {name} SHA-256 mismatch").into());
    }
    pending.as_file().sync_all()?;
    pending.persist(&path)?;
    File::open(cache)?.sync_all()?;
    Ok(path)
}

fn unpack(archive: &Path, root: &Path, cancelled: &dyn Fn() -> bool) -> Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(File::open(archive)?));
    let mut size = 0_u64;
    for (n, entry) in archive.entries()?.enumerate() {
        check_cancelled(cancelled)?;
        if n >= 20_000 {
            return Err("too many guest image entries".into());
        }
        let mut entry = entry?;
        size = size
            .checked_add(entry.size())
            .ok_or("guest archive size overflow")?;
        if size > 256 << 20 {
            return Err("guest archive exceeds 256 MiB expanded limit".into());
        }
        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir() || kind.is_symlink()) {
            return Err("unsupported guest archive entry".into());
        }
        entry.set_preserve_permissions(false);
        if !entry.unpack_in(root)? {
            return Err("guest archive path escapes image root".into());
        }
    }
    Ok(())
}

fn copy_into(
    source: &Path,
    root: &Path,
    destination: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let relative = destination.strip_prefix("/")?;
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err("invalid guest runtime path".into());
    }
    let target = root.join(relative);
    let mut parent = root.to_path_buf();
    for component in relative
        .parent()
        .ok_or("guest path needs a parent")?
        .components()
    {
        parent.push(component);
        match fs::symlink_metadata(&parent) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err("guest runtime parent is not a real directory".into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&parent)?,
            Err(error) => return Err(error.into()),
        }
    }
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(target)?;
    copy_chunks(&mut File::open(source)?, &mut output, cancelled)?;
    Ok(())
}

fn runtime(executable: &Path, log: &Path, cancelled: &dyn Fn() -> bool) -> Result<Vec<PathBuf>> {
    let mut header = [0; 20];
    File::open(executable)?.read_exact(&mut header)?;
    if &header[..6] != b"\x7fELF\x02\x01" || header[18..20] != [62, 0] {
        return Err("guest programs must be trusted Linux x86_64 ELF executables".into());
    }
    // only current ev and the installed host Bash are inspected, never image binaries.
    let output = match command(Command::new(tool("ldd")?).arg(executable), log, cancelled) {
        Ok(output) => output,
        Err(error) if error.to_string().contains("not a dynamic executable") => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(error),
    };
    if output.contains("not found") {
        return Err("ev runtime library is missing".into());
    }
    let mut paths: Vec<_> = output
        .split_whitespace()
        .filter(|word| word.starts_with('/'))
        .map(PathBuf::from)
        .collect();
    paths.sort();
    paths.dedup();
    if paths.is_empty() && !output.contains("statically linked") {
        return Err("could not identify ev dynamic loader and libraries".into());
    }
    Ok(paths)
}

fn firecracker(cache: &Path, archive: &Path, cancelled: &dyn Fn() -> bool) -> Result<PathBuf> {
    let firecracker = cache.join("firecracker");
    if !firecracker.try_exists()? {
        let mut archive = tar::Archive::new(GzDecoder::new(File::open(archive)?));
        let mut found = false;
        for entry in archive.entries()? {
            check_cancelled(cancelled)?;
            let mut entry = entry?;
            if entry.path()?.as_ref()
                != Path::new("release-v1.17.0-x86_64/firecracker-v1.17.0-x86_64")
            {
                continue;
            }
            if !entry.header().entry_type().is_file() || entry.size() > 32 << 20 {
                return Err("invalid Firecracker archive member".into());
            }
            let mut file = tempfile::NamedTempFile::new_in(cache)?;
            copy_chunks(&mut entry, &mut file, cancelled)?;
            fs::set_permissions(file.path(), fs::Permissions::from_mode(0o700))?;
            file.as_file().sync_all()?;
            file.persist(&firecracker)?;
            found = true;
            break;
        }
        if !found {
            return Err("Firecracker executable missing from release".into());
        }
    }
    if digest(&firecracker, cancelled)? != FC_DIGEST {
        return Err("cached Firecracker executable SHA-256 mismatch".into());
    }
    Ok(firecracker)
}

fn build_image(
    cache: &Path,
    executable: &Path,
    alpine: &Path,
    kernel: PathBuf,
    firecracker: PathBuf,
    log: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<Config> {
    let bash = tool("bash")?.canonicalize()?;
    let mut libs = runtime(executable, log, cancelled)?;
    libs.extend(runtime(&bash, log, cancelled)?);
    libs.sort();
    libs.dedup();
    let mut key = Sha256::new();
    key.update(INIT);
    key.update(digest(executable, cancelled)?);
    key.update(digest(&bash, cancelled)?);
    key.update(ALPINE.2);
    for path in &libs {
        key.update(path.as_os_str().as_encoded_bytes());
        key.update(digest(path, cancelled)?);
    }
    let image_dir = cache.join(format!("image-{:x}", key.finalize()));
    let config = if image_dir.try_exists()? {
        serde_json::from_reader(File::open(image_dir.join("config.json"))?)?
    } else {
        let _ = writeln!(io::stderr(), "ev vm: preparing guest image");
        let stage = tempfile::Builder::new()
            .prefix("image-pending-")
            .tempdir_in(cache)?;
        fs::set_permissions(stage.path(), fs::Permissions::from_mode(0o700))?;
        let root = stage.path().join("root");
        fs::create_dir(&root)?;
        unpack(alpine, &root, cancelled)?;
        for dir in ["proc", "sys", "dev", "run", "tmp", "data", "work"] {
            fs::create_dir_all(root.join(dir))?;
        }
        copy_into(executable, &root, Path::new("/bin/ev"), cancelled)?;
        copy_into(&bash, &root, Path::new("/bin/bash"), cancelled)?;
        for path in &libs {
            copy_into(path, &root, path, cancelled)?;
        }
        let init = root.join("init");
        fs::write(&init, INIT)?;
        fs::set_permissions(init, fs::Permissions::from_mode(0o755))?;
        let disk = stage.path().join("base.ext4");
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&disk)?;
        file.set_len(512 << 20)?;
        command(
            Command::new(tool("mkfs.ext4")?)
                .args(["-q", "-F", "-O", "^metadata_csum_seed,^orphan_file", "-d"])
                .arg(&root)
                .arg(&disk),
            log,
            cancelled,
        )?;
        file.sync_all()?;
        let config = Config {
        firecracker: Asset { path: firecracker, sha256: FC_DIGEST.into() },
        kernel: Asset { path: kernel, sha256: KERNEL.2.into() },
        rootfs: Asset { path: image_dir.join("base.ext4"), sha256: digest(&disk, cancelled)? },
        cpus: 1, memory_mib: 512,
        boot_args: "console=ttyS0 reboot=k panic=1 pci=off root=/dev/vda rw init=/init quiet loglevel=3".into(),
    };
        let mut metadata = private_file(&stage.path().join("config.json"), true)?;
        serde_json::to_writer(&mut metadata, &config)?;
        metadata.sync_all()?;
        fs::remove_dir_all(root)?;
        File::open(stage.path())?.sync_all()?;
        fs::rename(stage.path(), &image_dir)?;
        File::open(cache)?.sync_all()?;
        config
    };
    Ok(config)
}

fn retain_boot(config: &mut Config, root: &Path, cancelled: &dyn Fn() -> bool) -> Result<()> {
    let boot = root.join("boot");
    if !boot.try_exists()? {
        let stage = tempfile::Builder::new()
            .prefix("boot-pending-")
            .tempdir_in(root)?;
        fs::set_permissions(stage.path(), fs::Permissions::from_mode(0o700))?;
        for (name, asset, mode) in [
            ("firecracker", &config.firecracker, 0o700),
            ("vmlinux", &config.kernel, 0o600),
        ] {
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(stage.path().join(name))?;
            copy_chunks(&mut File::open(&asset.path)?, &mut output, cancelled)?;
            output.sync_all()?;
        }
        File::open(stage.path())?.sync_all()?;
        fs::rename(stage.path(), &boot)?;
        File::open(root)?.sync_all()?;
    }
    check_private(&boot, true)?;
    for (name, asset) in [
        ("firecracker", &mut config.firecracker),
        ("vmlinux", &mut config.kernel),
    ] {
        let path = boot.join(name);
        check_private(&path, false)?;
        if digest(&path, cancelled)? != asset.sha256 {
            return Err("retained VM boot asset SHA-256 mismatch".into());
        }
        asset.path = path;
    }
    Ok(())
}

impl Manager {
    /// Prepare a minimal guest, without host credentials, settings, journals or mounts.
    /// This caller supplies only the current trusted executable.
    pub fn prepare_guest(
        &self,
        cache: &Path,
        executable: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Config> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "VM lifecycle operation already active")?;
        let previous = self.previous()?;
        if previous
            .as_ref()
            .is_some_and(|record| !terminal(record.phase))
        {
            return Err("unresolved launch; recover before preparing a guest".into());
        }
        let config_path = self.root.join("guest.json");
        if config_path.try_exists()? {
            check_private(&config_path, false)?;
            return Ok(serde_json::from_reader(File::open(config_path)?)?);
        }
        if previous.is_some() {
            return Err(
                "this state belongs to a custom VM; use a new directory for automatic guest setup"
                    .into(),
            );
        }
        doctor()?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(cache)?;
        check_private(cache, true)?;
        let cache = fs::canonicalize(cache)?;
        let lock = private_file(&cache.join("lock"), true)?;
        check_private(&cache.join("lock"), false)?;
        let deadline = std::time::Instant::now() + Duration::from_secs(180);
        loop {
            match rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => break,
                Err(rustix::io::Errno::WOULDBLOCK) if std::time::Instant::now() < deadline => {
                    check_cancelled(cancelled)?;
                    thread::sleep(Duration::from_millis(50));
                }
                Err(error) => return Err(error.into()),
            }
        }
        let log = self.root.join("setup.log");
        let archive = fetch(&cache, FC_ARCHIVE, &log, cancelled)?;
        let kernel = fetch(&cache, KERNEL, &log, cancelled)?;
        let alpine = fetch(&cache, ALPINE, &log, cancelled)?;
        let firecracker = firecracker(&cache, &archive, cancelled)?;
        let mut config = build_image(
            &cache,
            executable,
            &alpine,
            kernel,
            firecracker,
            &log,
            cancelled,
        )?;
        retain_boot(&mut config, &self.root, cancelled)?;
        let mut pending = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(&mut pending, &config)?;
        pending.as_file().sync_all()?;
        pending.persist(config_path)?;
        File::open(&self.root)?.sync_all()?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_tools_have_standard_path_fallbacks() {
        let shell = tool_from_path("sh", std::ffi::OsStr::new("/nonexistent-service-path"));
        assert!(
            shell.is_ok(),
            "installed setup tools must be discoverable with a minimal service PATH: {shell:?}"
        );
    }

    #[test]
    fn boot_assets_are_retained_outside_the_cache() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        fs::DirBuilder::new().mode(0o700).create(&state).unwrap();
        let fc = temp.path().join("source-vmm");
        let kernel = temp.path().join("source-kernel");
        fs::write(&fc, b"vmm").unwrap();
        fs::write(&kernel, b"kernel").unwrap();
        let mut config = Config {
            firecracker: Asset {
                path: fc.clone(),
                sha256: digest(&fc, &|| false).unwrap(),
            },
            kernel: Asset {
                path: kernel.clone(),
                sha256: digest(&kernel, &|| false).unwrap(),
            },
            rootfs: Asset {
                path: temp.path().join("absent-image"),
                sha256: String::new(),
            },
            cpus: 1,
            memory_mib: 128,
            boot_args: String::new(),
        };
        retain_boot(&mut config, &state, &|| false).unwrap();
        fs::remove_file(fc).unwrap();
        fs::remove_file(kernel).unwrap();
        assert!(config.firecracker.path.starts_with(state.join("boot")));
        assert!(config.kernel.path.starts_with(state.join("boot")));
        super::super::validate(&config, &|| false, false).unwrap();
        assert_eq!(fs::read(config.kernel.path).unwrap(), b"kernel");
    }

    #[test]
    fn init_disables_kernel_immediate_reboot() {
        let temp = tempfile::tempdir().unwrap();
        let control = temp.path().join("ctrl-alt-del");
        let prefix = INIT.split("exec >/dev/console").next().unwrap().replace(
            "/proc/sys/kernel/ctrl-alt-del",
            &control.display().to_string(),
        );
        let script = format!("mount() {{ return 0; }}\ngrep() {{ return 0; }}\n{prefix}");
        assert!(
            Command::new("/bin/sh")
                .arg("-c")
                .arg(script)
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(fs::read_to_string(control).unwrap_or_default(), "0\n");
    }

    #[test]
    fn init_tolerates_kernel_mounted_dev() {
        let temp = tempfile::tempdir().unwrap();
        let prefix = INIT.split("exec >/dev/console").next().unwrap().replace(
            "/proc/sys/kernel/ctrl-alt-del",
            &temp.path().join("ctrl-alt-del").display().to_string(),
        );
        let script = format!(
            "mount() {{ case \"$*\" in *devtmpfs*) return 1;; esac; }}\ngrep() {{ return 0; }}\n{prefix}"
        );
        let output = Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "init rejected an already-mounted devtmpfs: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn guest_runtime_copy_rejects_parent_escape() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::write(&source, b"hello").unwrap();
        let root = temp.path().join("root");
        fs::create_dir(&root).unwrap();
        std::os::unix::fs::symlink(temp.path(), root.join("escape")).unwrap();
        assert!(copy_into(&source, &root, Path::new("/escape/new"), &|| false).is_err());
        assert!(!temp.path().join("new").exists());
    }

    #[test]
    fn expanded_image_limit_is_enforced_before_unpack() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bad.tgz");
        let gzip = flate2::write::GzEncoder::new(
            File::create(&path).unwrap(),
            flate2::Compression::fast(),
        );
        let mut archive = tar::Builder::new(gzip);
        let mut header = tar::Header::new_gnu();
        header.set_path("large").unwrap();
        header.set_size(257 << 20);
        header.set_mode(0o644);
        header.set_cksum();
        archive.append(&header, io::empty()).unwrap();
        archive.into_inner().unwrap().finish().unwrap();
        let root = temp.path().join("root");
        fs::create_dir(&root).unwrap();
        assert!(
            unpack(&path, &root, &|| false)
                .unwrap_err()
                .to_string()
                .contains("256 MiB")
        );
    }
}
