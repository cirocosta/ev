//! Whether a path a call names sits within the session directory, worked
//! out lexically without probing the filesystem.

use std::path::{Component, Path, PathBuf};

/// Whether a file-edit diff is within the session directory.
pub(super) fn diff_inside(cwd: &str, path: &str) -> bool {
    // rows are rebuilt on every update: plain paths compare as bytes.
    if !cwd.starts_with('/') || path.is_empty() {
        return false;
    }
    // one pass over the bytes: three substring searches per path cost
    // more than the rest of a replay's row building.
    let plain = |p: &str| {
        !p.as_bytes().windows(2).enumerate().any(|(i, w)| {
            w == b".." || w == b"//" || (w == b"/." && p.as_bytes().get(i + 2) == Some(&b'/'))
        })
    };
    if plain(cwd) && plain(path) && !path.starts_with("./") {
        let Some(rest) = path.strip_prefix('/') else {
            return true;
        };
        let root = cwd.trim_end_matches('/').trim_start_matches('/');
        return rest == root
            || root.is_empty()
            || rest
                .strip_prefix(root)
                .is_some_and(|tail| tail.starts_with('/'));
    }
    let cwd = Path::new(cwd);
    let path = Path::new(path);
    if !cwd.is_absolute() || path.as_os_str().is_empty() {
        return false;
    }
    // ordinary paths need no owned buffers; only parent steps need resolution.
    if !cwd
        .components()
        .chain(path.components())
        .any(|part| part == Component::ParentDir)
    {
        return !path.is_absolute() || path.starts_with(cwd);
    }
    let Some(root) = normalized_absolute(cwd, Path::new("/")) else {
        return false;
    };
    let (Some(path), Some(path_without_escape)) = (
        normalized_absolute(path, cwd),
        normalized_beneath(path, cwd, &root),
    ) else {
        return false;
    };
    path.starts_with(root) && path_without_escape
}

/// Resolves a path only when its components never escape `base`.
fn normalized_beneath(path: &Path, base: &Path, root: &Path) -> Option<bool> {
    let mut resolved = if path.is_absolute() {
        PathBuf::from("/")
    } else {
        base.to_path_buf()
    };
    let mut escaped = false;
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
                escaped |= !resolved.starts_with(root);
            }
            Component::Normal(part) => resolved.push(part),
            Component::Prefix(_) => return None,
        }
    }
    Some(!escaped)
}

/// Resolves components lexically without probing the filesystem.
fn normalized_absolute(path: &Path, base: &Path) -> Option<PathBuf> {
    let mut resolved = if path.is_absolute() {
        PathBuf::from("/")
    } else {
        base.to_path_buf()
    };
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
            }
            Component::Normal(part) => resolved.push(part),
            Component::Prefix(_) => return None,
        }
    }
    Some(resolved)
}
