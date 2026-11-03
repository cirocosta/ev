//! Private Chrome profiles, each held by a locked owner file, and the sweep
//! that removes those no live owner holds.
use crate::Result;
use fs2::FileExt;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io::Read,
};

pub(super) fn private_profile() -> Result<(tempfile::TempDir, File)> {
    private_profile_in(&std::env::temp_dir())
}
pub(super) fn private_profile_in(root: &std::path::Path) -> Result<(tempfile::TempDir, File)> {
    let profile = tempfile::Builder::new()
        .prefix("ev-chrome-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?;
    let pending = profile.path().join(".ev-owner.pending");
    let lock = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&pending)?;
    lock.try_lock_exclusive()?;
    // publish only the locked inode; a concurrent sweep cannot see an unlocked owner.
    fs::rename(pending, profile.path().join(".ev-owner"))?;
    Ok((profile, lock))
}
pub(super) fn sweep_profiles() {
    sweep_profiles_in(&std::env::temp_dir());
}
struct ProfileLease<'a>(&'a File);
impl Drop for ProfileLease<'_> {
    fn drop(&mut self) {
        let _ = FileExt::unlock(self.0);
    }
}
pub(super) fn sweep_profiles_in(root: &std::path::Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with("ev-chrome-")
            || !entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        let path = entry.path();
        let Ok(lock) = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path.join(".ev-owner"))
        else {
            continue;
        };
        if lock.try_lock_exclusive().is_ok() {
            let _lease = ProfileLease(&lock);
            let mut marker = String::new();
            let file = &lock;
            if file.take(64).read_to_string(&mut marker).is_err() {
                continue;
            }
            if !marker.is_empty() {
                let Ok(group) = marker.parse::<i32>() else {
                    continue;
                };
                if group <= 0
                    || nix::sys::signal::killpg(nix::unistd::Pid::from_raw(group), None)
                        != Err(nix::errno::Errno::ESRCH)
                {
                    continue;
                }
            }
            let _ = fs::remove_dir_all(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, os::unix::process::CommandExt, process::Command};
    #[test]
    fn profiles_are_private_and_a_sweep_cannot_remove_an_active_owner() {
        let root = tempfile::tempdir().unwrap();
        let (profile, lock) = private_profile_in(root.path()).unwrap();
        assert_eq!(
            profile.path().metadata().unwrap().permissions().mode() & 0o077,
            0
        );
        assert_eq!(lock.metadata().unwrap().permissions().mode() & 0o077, 0);
        sweep_profiles_in(root.path());
        assert!(profile.path().exists());
        // concurrent subprocess forks can briefly inherit the open file description.
        FileExt::unlock(&lock).unwrap();
        drop(lock);
        sweep_profiles_in(root.path());
        assert!(!profile.path().exists());
    }
    #[test]
    fn stale_sweep_keeps_a_live_group_when_its_owner_descriptor_is_lost() {
        let root = tempfile::tempdir().unwrap();
        let (profile, lock) = private_profile_in(root.path()).unwrap();
        let mut command = Command::new("/bin/sleep");
        command.arg("30").process_group(0);
        let mut child = command.spawn().unwrap();
        let mut marker = &lock;
        write!(marker, "{}", child.id()).unwrap();
        FileExt::unlock(&lock).unwrap();
        drop(lock);
        sweep_profiles_in(root.path());
        assert!(profile.path().exists());
        nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(i32::try_from(child.id()).unwrap()),
            nix::sys::signal::Signal::SIGKILL,
        )
        .unwrap();
        child.wait().unwrap();
        sweep_profiles_in(root.path());
        assert!(!profile.path().exists());
    }
    #[test]
    fn concurrent_startup_and_sweeping_keep_every_locked_profile() {
        let root = tempfile::tempdir().unwrap();
        let sweep_root = root.path().to_path_buf();
        let sweep = std::thread::spawn(move || {
            for _ in 0..100 {
                sweep_profiles_in(&sweep_root);
                std::thread::yield_now();
            }
        });
        let mut profiles = Vec::new();
        for _ in 0..40 {
            let (profile, lock) = private_profile_in(root.path()).unwrap();
            assert!(profile.path().exists());
            profiles.push((profile, lock));
        }
        sweep.join().unwrap();
        assert!(profiles.iter().all(|(profile, _)| profile.path().exists()));
    }
}
