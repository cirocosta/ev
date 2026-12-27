//! Keep scratch files out of Git across workspaces on this server.
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) async fn configure() -> io::Result<()> {
    // Read both XDG and ~/.gitconfig in Git's order. --global can skip
    // the former. Never let the launching checkout select a file to edit.
    let lookup = tokio::process::Command::new("git")
        .current_dir("/")
        .env_remove("GIT_DIR")
        .env_remove("GIT_CONFIG")
        .args([
            "config",
            "--null",
            "--show-scope",
            "--path",
            "--get",
            "core.excludesFile",
        ])
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(1), lookup).await??;
    let path = match output.status.code() {
        Some(0) => {
            let path = output
                .stdout
                .strip_prefix(b"global\0")
                .and_then(|value| value.strip_suffix(b"\0"))
                .ok_or_else(|| io::Error::other("core.excludesFile is not user-wide"))?;
            PathBuf::from(OsStr::from_bytes(path))
        }
        Some(1) => std::env::var_os("XDG_CONFIG_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".config")))
            .ok_or_else(|| io::Error::other("no Git config directory"))?
            .join("git/ignore"),
        _ => return Err(io::Error::other("could not read Git configuration")),
    };
    append_rule(&path)
}

fn append_rule(path: &Path) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(io::Error::other("relative core.excludesFile"));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // A managed, read-only file may already contain the rule.
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(libc::O_NONBLOCK);
    let mut file = options
        .clone()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
        .or_else(|_| options.open(path))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular Git excludes file"));
    }
    file.try_lock().map_err(io::Error::from)?;
    let mut existing = Vec::new();
    (&file).take(1024 * 1024).read_to_end(&mut existing)?;
    if existing.len() as u64 != file.metadata()?.len() {
        return Err(io::Error::other("Git excludes file changed or too large"));
    }
    // Leave explicit exceptions intact, including in CRLF files.
    for line in existing.split(|&b| b == b'\n') {
        match line.trim_ascii_end() {
            b".ev.local/" | b".ev.local" | b"!.ev.local/" | b"!.ev.local" => return Ok(()),
            _ => {}
        }
    }
    if existing.is_empty() || existing.ends_with(b"\n") {
        file.write_all(b".ev.local/\n")
    } else {
        file.write_all(b"\n.ev.local/\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn existing_rules_and_exceptions_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        for (name, rule) in [
            ("managed", ".ev.local/\r\n"),
            ("exception", "!.ev.local/\n"),
        ] {
            let path = dir.path().join(name);
            fs::write(&path, rule).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
            append_rule(&path).unwrap();
            assert_eq!(fs::read_to_string(path).unwrap(), rule);
        }
    }
}
