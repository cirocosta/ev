use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::{Dir, FileType, Mode, OFlags};
use serde_json::{Value, json};

use crate::api::ServerError;

const MAX_ENTRIES: usize = 2000;
const MAX_PATHS: usize = 50_000;
const MAX_IMAGE: u64 = 8 << 20;

pub(crate) fn read(root: &str, path: &str) -> Result<Value, ServerError> {
    Ok(ev_session::read_file(root, path)?)
}

pub(crate) fn list(root: &str, path: &str, deferred: bool) -> Result<Value, ServerError> {
    let file = open(root, path, true)?;
    let mut entries = directory(&file)?;
    let truncated = entries.len() > MAX_ENTRIES;
    entries.truncate(MAX_ENTRIES);
    let states = if deferred {
        BTreeMap::new()
    } else {
        git_status(root, path)?
    };
    let entries: Vec<Value> = entries
        .into_iter()
        .map(|(name, directory)| {
            let mut entry = json!({"name":name,"directory":directory});
            if let Some(status) = states.get(&name) {
                entry["git_status"] = json!(status);
            }
            entry
        })
        .collect();
    Ok(json!({"path":path,"entries":entries,"truncated":truncated,"git_deferred":deferred}))
}
pub(crate) fn status(root: &str, path: &str) -> Result<Value, ServerError> {
    let _ = open(root, path, true)?;
    Ok(json!({"path":path,"entries":git_status(root,path)?}))
}
pub(crate) fn all(root: &str) -> Result<Value, ServerError> {
    let _ = open(root, "", true)?;
    if let Ok(bytes) = git(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    ) {
        let mut names = BTreeSet::new();
        let mut truncated = false;
        for name in bytes.split(|b| *b == 0).filter(|n| !n.is_empty()) {
            let name = std::str::from_utf8(name)
                .map_err(|_| ServerError::invalid("workspace contains a non-UTF-8 file name"))?;
            if names.len() == MAX_PATHS {
                truncated = true;
                break;
            }
            if safe_parts(name, false).is_ok() {
                names.insert(name.to_owned());
            }
        }
        return Ok(json!({"files":names,"truncated":truncated}));
    }
    let root = open(root, "", true)?;
    let mut names = Vec::new();
    let mut truncated = false;
    walk(&root, "", 0, &mut names, &mut truncated)?;
    Ok(json!({"files":names,"truncated":truncated}))
}
fn walk(
    parent: &File,
    prefix: &str,
    depth: usize,
    names: &mut Vec<String>,
    truncated: &mut bool,
) -> Result<(), ServerError> {
    if depth > 64 {
        *truncated = true;
        return Ok(());
    }
    for (name, directory) in directory(parent)? {
        if names.len() >= MAX_PATHS {
            *truncated = true;
            break;
        }
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if directory {
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            let Ok(fd) =
                rustix::fs::openat(parent, name.as_str(), directory_flags(), Mode::empty())
            else {
                continue;
            };
            walk(&File::from(fd), &path, depth + 1, names, truncated)?;
        } else {
            names.push(path);
        }
    }
    Ok(())
}
fn directory(parent: &File) -> Result<Vec<(String, bool)>, ServerError> {
    let entries = Dir::read_from(parent).map_err(std::io::Error::from)?;
    let mut names = Vec::new();
    for entry in entries.take(MAX_PATHS + 1) {
        let entry = entry.map_err(std::io::Error::from)?;
        let name = entry
            .file_name()
            .to_str()
            .map_err(|_| ServerError::invalid("directory contains a non-UTF-8 file name"))?;
        if name == "." || name == ".." || name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let kind = entry.file_type();
        if kind == FileType::Directory || kind == FileType::RegularFile {
            names.push((name.to_owned(), kind == FileType::Directory));
        }
    }
    names.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(names)
}
pub(crate) fn image(root: &str, path: &str) -> Result<(Vec<u8>, &'static str), ServerError> {
    let file = open(root, path, false)?;
    let info = file.metadata()?;
    if !info.is_file() || info.len() > MAX_IMAGE {
        return Err(ServerError::invalid(
            "open an ordinary raster image of at most 8 MiB",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_IMAGE {
        return Err(ServerError::invalid("image exceeds 8 MiB"));
    }
    let mime = image_type(&bytes).ok_or_else(|| {
        ServerError::invalid("only PNG, JPEG, GIF or WebP raster images can be opened")
    })?;
    Ok((bytes, mime))
}
pub(crate) fn image_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}
fn directory_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}
fn open(root: &str, path: &str, directory: bool) -> Result<File, ServerError> {
    let parts = safe_parts(path, directory)?;
    let canonical = std::fs::canonicalize(root)?;
    let root = rustix::fs::open(&canonical, directory_flags(), Mode::empty())
        .map_err(std::io::Error::from)?;
    let mut file = File::from(root);
    for (index, part) in parts.iter().enumerate() {
        let flags = if directory || index < parts.len() - 1 {
            directory_flags()
        } else {
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK
        };
        let next =
            rustix::fs::openat(&file, *part, flags, Mode::empty()).map_err(std::io::Error::from)?;
        file = File::from(next);
    }
    Ok(file)
}
fn safe_parts(path: &str, directory: bool) -> Result<Vec<&str>, ServerError> {
    if directory && path.is_empty() {
        return Ok(Vec::new());
    }
    if path.is_empty() || Path::new(path).is_absolute() || path.contains(['\\', '\0']) {
        return Err(ServerError::invalid("use a safe session-relative path"));
    }
    let parts: Vec<_> = path.split('/').collect();
    if parts.iter().any(|part| {
        part.is_empty() || *part == "." || *part == ".." || part.eq_ignore_ascii_case(".git")
    }) {
        return Err(ServerError::invalid(
            "paths cannot traverse links, dot components, or .git",
        ));
    }
    Ok(parts)
}
fn git_status(root: &str, path: &str) -> Result<BTreeMap<String, String>, ServerError> {
    let paths = directory(&open(root, path, true)?)?;
    let allowed: BTreeSet<String> = paths.into_iter().map(|(name, _)| name).collect();
    let mut result = BTreeMap::new();
    let Ok(bytes) = git(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=normal",
            "--",
            if path.is_empty() { "." } else { path },
        ],
    ) else {
        return Ok(result);
    };
    let mut records = bytes.split(|b| *b == 0);
    while let Some(record) = records.next() {
        if record.len() < 4 {
            continue;
        }
        let status = String::from_utf8_lossy(&record[..2]).trim().to_owned();
        let name = String::from_utf8_lossy(&record[3..]);
        let relative = if path.is_empty() {
            name.as_ref()
        } else {
            let Some(relative) = name.strip_prefix(path).and_then(|s| s.strip_prefix('/')) else {
                continue;
            };
            relative
        };
        let first = relative.split('/').next().unwrap_or_default();
        if allowed.contains(first) {
            result.insert(first.to_owned(), status);
        }
        if record[..2].contains(&b'R') || record[..2].contains(&b'C') {
            let _ = records.next();
        }
    }
    Ok(result)
}
pub(crate) fn git(root: &str, args: &[&str]) -> Result<Vec<u8>, ServerError> {
    git_with_timeout(root, args, Duration::from_secs(5))
}
pub(crate) fn git_with_timeout(
    root: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<Vec<u8>, ServerError> {
    use tokio::io::AsyncReadExt;
    let root = PathBuf::from(root);
    let args: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
    tokio::runtime::Handle::current().block_on(async move {
        let mut command = tokio::process::Command::new("git");
        command
            .arg("-C")
            .arg(root)
            .args(["-c", "core.fsmonitor=false"])
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        for (key, _) in std::env::vars().filter(|(key, _)| key.starts_with("GIT_")) {
            command.env_remove(key);
        }
        command.env("GIT_OPTIONAL_LOCKS", "0");
        let mut child = command.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ServerError::internal("git stdout unavailable"))?;
        let operation = async {
            let mut bytes = Vec::new();
            stdout.take((16 << 20) + 1).read_to_end(&mut bytes).await?;
            if bytes.len() > 16 << 20 {
                return Err(ServerError::invalid("git file listing exceeds 16 MiB"));
            }
            let status = child.wait().await?;
            if !status.success() {
                return Err(ServerError::invalid(
                    "directory is not a readable Git worktree",
                ));
            }
            Ok(bytes)
        };
        tokio::time::timeout(timeout, operation)
            .await
            .map_err(|_| {
                ServerError::new(
                    axum::http::StatusCode::GATEWAY_TIMEOUT,
                    "unavailable",
                    "Git status timed out",
                )
            })?
    })
}

pub(crate) fn repository(root: &str) -> String {
    git(root, &["config", "--get", "remote.origin.url"])
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|value| ev_store::project::normalize_repository(value.trim()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_links_and_parent_paths() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), "text").unwrap();
        std::os::unix::fs::symlink("file", root.path().join("link")).unwrap();
        assert!(open(root.path().to_str().unwrap(), "link", false).is_err());
        for path in [
            "../file",
            "/file",
            "a/../file",
            ".git/config",
            ".GIT/config",
            "a\\file",
            "a//file",
        ] {
            assert!(safe_parts(path, false).is_err(), "{path}");
        }
        assert_eq!(
            directory(&open(root.path().to_str().unwrap(), "", true).unwrap()).unwrap(),
            vec![("file".into(), false)]
        );
    }
}
