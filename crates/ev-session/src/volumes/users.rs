//! Which sessions may work in a workspace, so that none loses the files it
//! works on. Any doubt counts as a use.
use crate::{ErrorCode, Manager, Path, PathBuf, Result, SessionError, Value, fs, lock, text};
use std::os::unix::ffi::OsStrExt as _;

/// Whether a session with these `links` may work in the workspace at `path`.
pub(super) fn works_in(links: &Value, path: &Path) -> bool {
    let cwd = Path::new(text(links, "cwd"));
    if !cwd.is_absolute() || cwd.starts_with(path) {
        return true;
    }
    match cwd.canonicalize() {
        Ok(canonical) => canonical.starts_with(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            !missing_cwd_disjoint(cwd, path) && !prepares_beside(links, path)
        }
        Err(_) => true,
    }
}

/// Whether the header of a retired journal shows a session that could not
/// work in the workspace at `path`.
pub(super) fn retired_outside(header: &Value, path: &Path) -> bool {
    !crate::lifecycle::retired_header_may_use(header, path)
        && !Path::new(text(header, "cwd"))
            .canonicalize()
            .is_ok_and(|cwd| cwd.starts_with(path))
}

// Only a normal missing suffix below a verified disjoint directory is safe.
pub(super) fn missing_cwd_disjoint(cwd: &Path, workspace: &Path) -> bool {
    use std::path::Component;
    if !cwd.is_absolute()
        || cwd
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    let Some(workspace) = canonical_workspace_location(workspace) else {
        return false;
    };
    let mut ancestor = cwd;
    loop {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) => {
                if !metadata.is_dir() {
                    return false;
                }
                return ancestor.canonicalize().is_ok_and(|resolved| {
                    !resolved.starts_with(&workspace) && !workspace.starts_with(&resolved)
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(parent) = ancestor.parent() else {
                    return false;
                };
                ancestor = parent;
            }
            Err(_) => return false,
        }
    }
}

// A retired workspace can be absent before its receipt is durable. Resolve
// only normal missing components under a verified existing directory; the
// store still verifies the exact creation generation before retirement.
pub(super) fn canonical_workspace_location(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return None;
    }
    let mut ancestor = path;
    loop {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) => {
                if !metadata.is_dir() {
                    return None;
                }
                let resolved = ancestor.canonicalize().ok()?;
                return Some(resolved.join(path.strip_prefix(ancestor).ok()?));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                ancestor = ancestor.parent()?;
            }
            Err(_) => return None,
        }
    }
}

/// A failed checkout and its neighbors share the same existing ancestor,
/// `live`. Only exempt an unpublished sibling with independent sources.
pub(super) fn prepares_beside(links: &Value, workspace: &Path) -> bool {
    let volume = &links["volume"];
    let handle = text(volume, "handle");
    let Some(own) = workspace.parent() else {
        return false;
    };
    let Some(live) = own.parent() else {
        return false;
    };
    let directory = live.join(handle);
    if ev_store::volume::check_handle(handle).is_err()
        || directory == own
        || Path::new(text(links, "cwd")) != directory.join("data")
        || !fs::symlink_metadata(&directory)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return false;
    }
    let Some(resolved) = canonical_workspace_location(workspace) else {
        return false;
    };
    let reads = |source: &str| {
        let path = Path::new(source);
        if path.is_absolute() {
            return source_may_overlap(path, workspace, &resolved);
        }
        let Some((_, local)) = source
            .split_once("://")
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("file"))
        else {
            return false;
        };
        // Git decodes file URLs before the filesystem resolves symlinks
        // and `..`. URL normalization would erase those parent components.
        let decoded: std::borrow::Cow<'_, [u8]> =
            percent_encoding::percent_decode_str(local).into();
        let Some(start) = decoded.iter().position(|&byte| byte == b'/') else {
            return true;
        };
        let path = Path::new(std::ffi::OsStr::from_bytes(&decoded[start..]));
        source_may_overlap(path, workspace, &resolved)
    };
    !["requested", "inputs"]
        .iter()
        .filter_map(|list| volume[list].as_array())
        .flatten()
        .any(|input| {
            own.file_name().and_then(|name| name.to_str()) == Some(text(input, "volume"))
                || reads(text(input, "directory"))
                || reads(text(input, "repository"))
        })
}

pub(super) fn source_may_overlap(source: &Path, workspace: &Path, resolved: &Path) -> bool {
    if source.starts_with(workspace) || workspace.starts_with(source) {
        return true;
    }
    let location = match source.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let Some(path) = canonical_workspace_location(source) else {
                return true;
            };
            path
        }
        Err(_) => return true,
    };
    location.starts_with(resolved) || resolved.starts_with(location)
}

impl Manager {
    /// An open session whose directory is inside `path`.
    pub(super) fn working_in(&self, path: &Path) -> Result<Option<String>> {
        self.scan_working_in(path, |_| Ok(()))
    }

    pub(super) fn scan_working_in(
        &self,
        path: &Path,
        mut before_read: impl FnMut(&str) -> Result<()>,
    ) -> Result<Option<String>> {
        for id in self.journaled_ids()? {
            let id = id?;
            before_read(&id)?;
            let within = |closed: bool, links: &Value| {
                !closed && Path::new(text(links, "cwd")).starts_with(path)
            };
            let working = if let Some(working) = self.with_links(&id, within) {
                working
            } else {
                #[cfg(test)]
                if let Some(hook) = super::BEFORE_WORKING_REPLAY.take() {
                    hook();
                }
                match self.readable_state(&id) {
                    Ok(state) => within(state.closed, &state.session),
                    Err(error)
                        if error.code == ErrorCode::Invalid
                            && self.retired_dependency_header(&id).is_some_and(|header| {
                                !crate::lifecycle::retired_header_may_use(&header, path)
                            }) =>
                    {
                        false
                    }
                    Err(error) => return Err(error),
                }
            };
            if working {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// Under the manager admission fence, prove no active session can still
    /// use the owned workspace. A damaged journal may only rule out a known
    /// disjoint binding, never prove an occupied workspace settled.
    pub(crate) fn check_reclaim_users(&self, id: &str, path: &Path) -> Result<()> {
        for other in self.journaled_ids()? {
            let other = other?;
            if other != id && self.may_use(&other, path)? {
                return Err(SessionError::conflict(format!(
                    "close session {other}, which may work in this volume, before retrying cleanup"
                )));
            }
        }
        Ok(())
    }

    /// Whether the session `id` is active and may work in `path`.
    pub(super) fn may_use(&self, id: &str, path: &Path) -> Result<bool> {
        if let Some(session) = self.loaded(id) {
            let owner = lock(&session.inner);
            if owner.broken.is_some() || session.inner.is_poisoned() {
                // Retain on a failed live fold; the caller can retry.
                return Err(SessionError::conflict(
                    "another session's workspace use is uncertain",
                ));
            }
            return Ok(works_in(&owner.state.session, path)
                && (!owner.state.closed
                    || (session.tools.get().is_some()
                        && owner.resource_cleanup != crate::ResourceCleanup::Complete)
                    || session.lifecycle.try_lock().is_err()
                    || self
                        .config
                        .archive_terminal_idle
                        .as_ref()
                        .is_some_and(|idle| !idle(&session))));
        }
        let uses = |closed: bool, links: &Value| !closed && works_in(links, path);
        if let Some(active) = self.with_links(id, uses) {
            return Ok(active);
        }
        match self.capture_lifecycle_state(id) {
            Ok(state) => Ok(uses(state.closed, &state.session)),
            Err(error)
                if error.code == ErrorCode::Invalid
                    && self
                        .retired_dependency_header(id)
                        .is_some_and(|header| retired_outside(&header, path)) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
}
