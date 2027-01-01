//! Human editor saves with descriptor-relative paths and optimistic versions.
use crate::ErrorCode;
use crate::journal::AppendClass;
use crate::{
    Arc, BTreeMap, Path, Result, Session, SessionError, Value, fs, json, lock, new_id, text,
};
use ev_protocol::MAX_FILE_BYTES as MAX_FILE;
use rustix::fs::{AtFlags, Mode, OFlags, open, openat, renameat, unlinkat};
use std::{
    fs::{File, Metadata},
    io::{Read, Write},
    os::fd::OwnedFd,
};

#[derive(serde::Deserialize)]
struct SaveRequest {
    path: String,
    content: String,
    version: String,
}

/// An error after a save replaced the file.
fn saved_uncertain(step: &str, error: impl std::fmt::Display) -> SessionError {
    SessionError::new(
        ErrorCode::SavedUncertain,
        format!("file saved, but {step} failed; reload before retrying: {error}"),
    )
}

struct OpenFile {
    parent: OwnedFd,
    name: String,
    path: String,
    file: File,
}
impl OpenFile {
    /// Put `content` in place of the file if it still is `version`, and
    /// return the new file.
    fn replace(&self, content: &str, version: &str) -> Result<File> {
        let temporary = format!(".ev-save-{}", new_id());
        let mut temporary_file: File = openat(
            &self.parent,
            temporary.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(io_error)?
        .into();
        let write = (|| -> Result<()> {
            temporary_file.set_permissions(self.file.metadata()?.permissions())?;
            temporary_file.write_all(content.as_bytes())?;
            temporary_file.sync_all()?;
            let current: File = openat(
                &self.parent,
                self.name.as_str(),
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io_error)?
            .into();
            let metadata = current.metadata()?;
            check_metadata(&metadata)?;
            let bytes = read_bounded(&current, &metadata)?;
            if file_version(&metadata, &bytes) != version {
                return Err(SessionError::conflict(
                    "file changed; reload it before saving",
                ));
            }
            renameat(
                &self.parent,
                temporary.as_str(),
                &self.parent,
                self.name.as_str(),
            )
            .map_err(io_error)?;
            Ok(())
        })();
        if write.is_err() {
            let _ = unlinkat(&self.parent, temporary.as_str(), AtFlags::empty());
        }
        write.map(|()| temporary_file)
    }
    fn open(root: &str, path: &str) -> Result<Self> {
        let parts = components(path)?;
        Self::open_parts(root, path, &parts, false)
    }
    fn open_skill(root: &str, path: &str) -> Result<Self> {
        let relative = components(path)?;
        // walk the admitted absolute root too; it may have changed during decoding.
        let mut parts: Vec<_> = root.split('/').filter(|part| !part.is_empty()).collect();
        parts.extend(relative);
        Self::open_parts("/", path, &parts, false)
    }
    fn captured(target: &Path, requested: &str) -> Result<Self> {
        let target = target
            .to_str()
            .ok_or_else(|| SessionError::invalid("file target must be UTF-8"))?;
        let parts: Vec<_> = target.split('/').filter(|part| !part.is_empty()).collect();
        if parts.is_empty() {
            return Err(SessionError::invalid("file must have a name"));
        }
        Self::open_parts("/", requested, &parts, true)
    }
    fn open_parts(root: &str, path: &str, parts: &[&str], accessible: bool) -> Result<Self> {
        // native known-file access needs search, not directory-list permission.
        let directory = if accessible {
            #[cfg(target_os = "macos")]
            let flags = OFlags::from_bits_retain(libc::O_SEARCH as _);
            #[cfg(target_os = "linux")]
            let flags = OFlags::PATH | OFlags::DIRECTORY;
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let flags = OFlags::RDONLY | OFlags::DIRECTORY;
            flags
        } else {
            OFlags::RDONLY | OFlags::DIRECTORY
        };
        // scoped roots may themselves be links; captured paths start at /.
        // components beneath either root must not follow newly introduced links.
        let mut parent =
            open(root, directory | OFlags::CLOEXEC, Mode::empty()).map_err(io_error)?;
        for part in &parts[..parts.len() - 1] {
            parent = openat(
                &parent,
                *part,
                directory | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io_error)?;
        }
        // Linux O_PATH permits replacement but cannot sync the directory. Prefer
        // a readable final parent; if unavailable, keep truthful save uncertainty.
        #[cfg(target_os = "linux")]
        if accessible
            && let Ok(readable) = openat(
                &parent,
                ".",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
        {
            parent = readable;
        }
        let name = parts[parts.len() - 1].to_owned();
        let file: File = openat(
            &parent,
            name.as_str(),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io_error)?
        .into();
        check_metadata(&file.metadata()?)?;
        Ok(Self {
            parent,
            name,
            path: path.into(),
            file,
        })
    }
    fn read(&mut self) -> Result<Value> {
        Ok(self.read_if_changed(None)?.expect("unconditional read"))
    }
    fn read_if_changed(&mut self, known_version: Option<&str>) -> Result<Option<Value>> {
        let (content, version) = self.read_text()?;
        Ok((known_version != Some(&version)).then(|| file_value(&self.path, content, &version)))
    }
    fn read_text(&mut self) -> Result<(String, String)> {
        let metadata = self.file.metadata()?;
        check_metadata(&metadata)?;
        let bytes = read_bounded(&self.file, &metadata)?;
        if bytes.len() > MAX_FILE || bytes.contains(&0) {
            return Err(SessionError::invalid(
                "file must be UTF-8 text of at most 2.5 MiB",
            ));
        }
        let content = String::from_utf8(bytes)
            .map_err(|_| SessionError::invalid("file must contain UTF-8 text"))?;
        let version = file_version(&metadata, content.as_bytes());
        Ok((content, version))
    }
}
pub(crate) fn components(path: &str) -> Result<Vec<&str>> {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') {
        return Err(SessionError::invalid(
            "file path must be a relative path within the session directory",
        ));
    }
    let parts: Vec<_> = path.split('/').collect();
    if parts.iter().any(|part| {
        part.is_empty() || *part == "." || *part == ".." || part.eq_ignore_ascii_case(".git")
    }) {
        return Err(SessionError::invalid(
            "file path must not contain empty, dot, parent, or .git components",
        ));
    }
    Ok(parts)
}
pub(super) fn check_metadata(metadata: &Metadata) -> Result<()> {
    if !metadata.is_file() || metadata.len() > MAX_FILE as u64 {
        return Err(SessionError::invalid(
            "file must be a regular text file of at most 2.5 MiB",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o7000 != 0 {
            return Err(SessionError::invalid(
                "file has unsupported special permissions",
            ));
        }
    }
    Ok(())
}
/// A file as the editor reads it; `json!` would copy the content.
fn file_value(path: &str, content: String, version: &str) -> Value {
    let mut file = json!({"path":path,"version":version});
    file["content"] = Value::String(content);
    file
}
/// What `file` holds, up to one byte past [`MAX_FILE`], in a buffer of the
/// size `metadata` gives: a bounded reader gives none to start from.
fn read_bounded(file: &File, metadata: &Metadata) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0).min(MAX_FILE));
    file.take((MAX_FILE + 1) as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}
pub(crate) fn io_error(error: rustix::io::Errno) -> SessionError {
    if error == rustix::io::Errno::NOENT {
        return SessionError::new(ErrorCode::NotFound, "no such file or directory");
    }
    std::io::Error::from_raw_os_error(error.raw_os_error()).into()
}

pub fn file_version(metadata: &Metadata, bytes: &[u8]) -> String {
    // ring's assembly is several times as fast as sha2, which has no SHA
    // instructions on arm64.
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        for n in [
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime().cast_unsigned(),
            metadata.mtime_nsec().cast_unsigned(),
        ] {
            hash.update(&n.to_le_bytes());
        }
    }
    #[cfg(not(unix))]
    hash.update(&metadata.len().to_le_bytes());
    hash.update(bytes);
    crate::hex(hash.finish().as_ref())
}
pub fn read_file(root: &str, path: &str) -> Result<Value> {
    OpenFile::open(root, path)?.read()
}

fn accessible_target(cwd: &str, path: &str) -> Result<crate::PathBuf> {
    if path.is_empty() {
        return Err(SessionError::invalid("file path must not be empty"));
    }
    let target = fs::canonicalize(Path::new(cwd).join(path)).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            SessionError::new(ErrorCode::NotFound, "no such file or directory")
        } else {
            error.into()
        }
    })?;
    if target.to_str().is_none() {
        return Err(SessionError::invalid("file target must be UTF-8"));
    }
    Ok(target)
}

/// The catalog-validated skill directory for one request.
pub struct SkillRoot {
    session: Arc<Session>,
    path: String,
}

impl SkillRoot {
    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn save_file(self, client: &str, request: Value) -> Result<Value> {
        self.session.save_file_at(client, request, Some(self.path))
    }
}

// The test counter observes actual per-path operations, including ones
// performed during confinement before a file enters the edit fold.
macro_rules! change_path {
    ($step:literal, $path:expr) => {{
        #[cfg(test)]
        CHANGE_WORK.with_borrow_mut(|work| {
            if let Some(work) = work {
                work.push(($step, ($path).to_string()));
            }
        });
        Path::new($path)
    }};
}

impl Session {
    pub fn read_file(&self, path: &str) -> Result<(Value, crate::PathBuf)> {
        let (mut opened, target) = self.open_file(path)?;
        Ok((opened.read()?, target))
    }
    /// Read the same bounded working file, omitting the body only for an exact version match.
    pub fn read_file_if_changed(
        &self,
        path: &str,
        known_version: &str,
    ) -> Result<Option<(Value, crate::PathBuf)>> {
        let (mut opened, target) = self.open_file(path)?;
        Ok(opened
            .read_if_changed(Some(known_version))?
            .map(|file| (file, target)))
    }
    /// Validate the working text and return its save version and resolved target.
    pub fn read_file_version(&self, path: &str) -> Result<(String, crate::PathBuf)> {
        let (mut opened, target) = self.open_file(path)?;
        let (_, version) = opened.read_text()?;
        Ok((version, target))
    }
    fn open_file(&self, path: &str) -> Result<(OpenFile, crate::PathBuf)> {
        self.verify_workspace()?;
        let cwd = text(&lock(&self.inner).state.session, "cwd").to_owned();
        let target = accessible_target(&cwd, path)?;
        Ok((OpenFile::captured(&target, path)?, target))
    }
    /// Keep native target coordination through the caller's final journal append.
    pub(crate) fn with_plan_file<T>(
        &self,
        cwd: &str,
        path: &str,
        accept: impl FnOnce(ev_protocol::FileContent) -> Result<T>,
    ) -> Result<T> {
        self.verify_workspace()?;
        ev_tools::files::coordination::coordinate(&Path::new(cwd).join(path), |_| {
            let value = OpenFile::open(cwd, path)?.read()?;
            let file: ev_protocol::FileContent = serde_json::from_value(value)?;
            if file.content.trim().is_empty() || file.content.len() > ev_protocol::MAX_PLAN_BYTES {
                return Err(SessionError::invalid(
                    "plan must be nonempty UTF-8 text of at most 256 KiB",
                ));
            }
            accept(file)
        })
        .map_err(|error| SessionError::unavailable(error.to_string()))?
    }
    #[cfg(feature = "test-support")]
    pub fn skill_root_resolutions(&self) -> u64 {
        self.skill_root_resolutions.load(crate::Ordering::Relaxed)
    }

    pub fn skill_root(self: Arc<Self>, location: &str) -> Result<SkillRoot> {
        #[cfg(feature = "test-support")]
        self.skill_root_resolutions
            .fetch_add(1, crate::Ordering::Relaxed);
        self.verify_workspace()?;
        let catalog = {
            let owner = lock(&self.inner);
            owner.state.session["skills"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        };
        if location.is_empty() || !catalog.iter().any(|skill| text(skill, "path") == location) {
            return Err(SessionError::invalid(
                "this session's captured catalog does not list that skill location",
            ));
        }
        let root = Path::new(location)
            .parent()
            .ok_or_else(|| SessionError::invalid("skill path has no directory"))?;
        if !root.is_absolute() || fs::canonicalize(root)? != root {
            return Err(SessionError::conflict(
                "skill directory is no longer canonical; rediscover before editing",
            ));
        }
        Ok(SkillRoot {
            session: self,
            path: root.to_string_lossy().into_owned(),
        })
    }
    pub fn save_file(self: &Arc<Self>, client: &str, request: Value) -> Result<Value> {
        self.save_file_at(client, request, None)
    }
    fn save_file_at(
        self: &Arc<Self>,
        client: &str,
        request: Value,
        root: Option<String>,
    ) -> Result<Value> {
        self.verify_workspace()?;
        let SaveRequest {
            path,
            content,
            version,
        } = serde_json::from_value(request)?;
        if content.len() > MAX_FILE || content.contains('\0') {
            return Err(SessionError::invalid(
                "file content must be UTF-8 text of at most 2.5 MiB",
            ));
        }
        if root.is_some() {
            components(&path)?;
        }
        let cwd = {
            let mut owner = lock(&self.inner);
            self.action(&owner, client)?;
            if owner.saving {
                return Err(SessionError::conflict("another file save is in progress"));
            }
            owner.saving = true;
            text(&owner.state.session, "cwd").to_owned()
        };
        let scoped = root.is_some();
        let cwd = root.unwrap_or(cwd);
        let outcome = (|| {
            let _publication = ev_tools::files::coordination::publication();
            // capture the alias once; coordination and replacement use only this target.
            let absolute = if scoped {
                Path::new(&cwd).join(&path)
            } else {
                accessible_target(&cwd, &path)?
            };
            ev_tools::files::coordination::coordinate(&absolute, |key| {
                self.replace_file_at(
                    client,
                    &cwd,
                    SaveRequest {
                        path,
                        content,
                        version,
                    },
                    key,
                    scoped,
                )
            })
            .map_err(|error| SessionError::unavailable(error.to_string()))?
        })();
        {
            let mut owner = lock(&self.inner);
            owner.saving = false;
            self.changed.notify_all();
        }
        self.start_turn();
        outcome
    }
    /// Whether `path` is one of the journals of this server's sessions.
    fn is_journal(&self, path: &Path) -> Result<bool> {
        let journals = fs::canonicalize(&self.config.directory)?;
        Ok(fs::canonicalize(path).is_ok_and(|target| {
            target.parent() == Some(journals.as_path())
                && target.extension().is_some_and(|ext| ext == "jsonl")
                && target
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .is_some_and(crate::valid_id)
        }))
    }

    fn replace_file_at(
        &self,
        client: &str,
        cwd: &str,
        request: SaveRequest,
        key: &Path,
        scoped: bool,
    ) -> Result<Value> {
        let SaveRequest {
            path,
            content,
            version,
        } = request;
        if self.is_journal(key)? {
            // replacement would detach the owner's locked append descriptor.
            return Err(SessionError::invalid(
                "session journals are read-only in the file editor",
            ));
        }
        let mut opened = if scoped {
            OpenFile::open_skill(cwd, &path)?
        } else {
            OpenFile::captured(key, &path)?
        };
        let (before, before_version) = opened.read_text()?;
        if version.is_empty() || before_version != version {
            return Err(SessionError::conflict(
                "file changed; reload it before saving",
            ));
        }
        let saved = opened.replace(&content, &version)?;
        ev_tools::files::coordination::human_saved(key);
        // return the committed snapshot, never a later writer's version.
        // the rename is done: a failure from here must tell the editor to reload.
        let metadata = saved
            .metadata()
            .map_err(|error| saved_uncertain("version confirmation", error))?;
        let saved_version = file_version(&metadata, content.as_bytes());
        // the key follows links, but the session and its tools name a file
        // below cwd as cwd spells it, which differs when cwd is a link (on
        // macOS, any path below /tmp or /var).
        let absolute = &fs::canonicalize(cwd)
            .ok()
            .and_then(|real| Some(Path::new(cwd).join(key.strip_prefix(real).ok()?)))
            .unwrap_or_else(|| key.to_path_buf());
        let mut facts = ev_tools::files::edit_summary(absolute, &before, &content, false);
        let mut owner = lock(&self.inner);
        if owner
            .state
            .touched
            .contains(absolute.to_str().unwrap_or(""))
        {
            facts.before.clear();
        }
        self.append(
            &mut owner,
            "file.edit",
            "file_edit",
            json!({"client":client,"edit":facts}),
            AppendClass::Normal,
        )
        .map_err(|error| saved_uncertain("its session record", error))?;
        drop(owner);
        File::from(opened.parent)
            .sync_all()
            .map_err(|error| saved_uncertain("directory sync", error))?;
        Ok(file_value(&path, content, &saved_version))
    }

    pub fn changes(&self) -> Result<Value> {
        Ok(self.read_changes(true, None, None))
    }

    /// The same file rows and net counts, without constructing patch hunks.
    pub fn changes_summary(&self) -> Result<Value> {
        Ok(self.read_changes(false, None, None))
    }

    /// The recorded net patch for an absolute path or one relative to this session.
    pub fn file_change(&self, path: &str) -> Value {
        let path = {
            let owner = lock(&self.inner);
            Path::new(text(&owner.state.session, "cwd")).join(path)
        };
        self.read_changes(true, Some(&path), None)
    }

    /// A workspace browser reads only this chapter's root, even when the
    /// journal also mentions files opened in a general-purpose editor.
    pub fn workspace_changes(&self, root: &str, hunks: bool, path: Option<&str>) -> Result<Value> {
        self.verify_workspace()?;
        if !root.starts_with('/') || self.cwd() != root {
            return Err(SessionError::conflict("The workspace changed"));
        }
        if let Some(path) = path {
            components(path)?;
        }
        let selected = path.map(|name| Path::new(root).join(name));
        Ok(self.read_changes(hunks, selected.as_deref(), Some(root)))
    }

    fn read_changes(&self, hunks: bool, selected: Option<&Path>, root: Option<&str>) -> Value {
        // file edits and tool results with edit facts both name an "edit".
        let events = self.events_mentioning("\"edit\"");
        let mut edits: BTreeMap<String, FoldedEdit> = BTreeMap::new();
        let mut order = Vec::new();
        for event in &events {
            let (edit, human) = if text(event, "type") == "file.edit" {
                (&event["file_edit"]["edit"], true)
            } else {
                // a program's nested result reports its edit as any tool's does.
                let result = if text(event, "type") == "codemode.result" {
                    &event["codemode_result"]
                } else {
                    &event["message"]
                };
                if result["failed"].as_bool().unwrap_or(false) {
                    continue;
                }
                (&result["facts"]["edit"], false)
            };
            let path = text(edit, "path");
            if path.is_empty() || selected.is_some_and(|wanted| Path::new(path) != wanted) {
                continue;
            }
            // Equivalent recorded spellings (e.g. dir/./file) identify the
            // same selected file. Fold them in journal order under its first name.
            let key = if selected.is_some() {
                order.first().map_or(path, String::as_str)
            } else {
                path
            };
            if let Some(entry) = edits.get_mut(key) {
                entry.1 += 1;
                entry.2 += usize::from(human);
                entry.4 &= text(edit, "before_hash") == entry.3;
                entry.3 = text(edit, "after_hash").into();
            } else {
                order.push(path.to_owned());
                edits.insert(
                    path.into(),
                    (
                        edit.clone(),
                        1,
                        usize::from(human),
                        text(edit, "after_hash").into(),
                        true,
                    ),
                );
            }
        }
        let mut changes = Vec::new();
        let mut outside = 0;
        for path in order {
            let edit = edits.remove(&path).expect("ordered edit");
            let scoped = if let Some(root) = root {
                let Some(name) = Path::new(&path)
                    .strip_prefix(root)
                    .ok()
                    .and_then(Path::to_str)
                    .filter(|name| components(name).is_ok())
                else {
                    outside += 1;
                    continue;
                };
                Some((root, name))
            } else {
                None
            };
            changes.push(render_change(&path, &edit, hunks, scoped));
        }
        let mut result = json!({"files":changes});
        if outside > 0 {
            result["outside"] = json!(outside);
        }
        result
    }
}
#[cfg(test)]
thread_local! {
    pub(crate) static CHANGE_WORK: std::cell::RefCell<Option<Vec<(&'static str, String)>>> =
        const { std::cell::RefCell::new(None) };
}

type FoldedEdit = (Value, usize, usize, String, bool);

fn changed_text(path: &str, scoped: Option<(&str, &str)>) -> Option<(String, bool)> {
    if let Some((root, name)) = scoped {
        // A recorded file or one of its parents may have become a link.
        // Only a missing entry counts as a deletion.
        return match OpenFile::open(root, name) {
            Ok(mut file) => file.read_text().ok().map(|(text, _)| (text, false)),
            Err(error) if error.code == ErrorCode::NotFound => Some((String::new(), true)),
            Err(_) => None,
        };
    }
    let text = if change_path!("exists", path).exists() {
        ev_tools::files::read_text(change_path!("read", path)).ok()?
    } else {
        String::new()
    };
    Some((text, !change_path!("exists", path).exists()))
}

fn render_change(
    path: &str,
    (first, count, human, last, chained): &FoldedEdit,
    hunks: bool,
    scoped: Option<(&str, &str)>,
) -> Value {
    let mut value = json!({"path":path,"edits":count,"human_edits":human,"created":first["created"].as_bool().unwrap_or(false)});
    if !hunks {
        value["net_available"] = json!(false);
    }
    let before = text(first, "before");
    if !first["created"].as_bool().unwrap_or(false)
        && ev_tools::files::content_hash(before) != text(first, "before_hash")
    {
        value["note"] = json!("Its first version was not kept, so only its steps show.");
    } else {
        let Some((after, gone)) = changed_text(path, scoped) else {
            value["note"] = if scoped.is_some() {
                json!("This file cannot be previewed as workspace text.")
            } else {
                json!("It is not a text file now.")
            };
            return value;
        };
        let (added, removed) = if hunks {
            let facts =
                ev_tools::files::edit_facts(change_path!("hunks", path), before, &after, false);
            value["net"] = json!(facts.diff);
            let edit = facts.edit.expect("edit facts");
            (edit.added, edit.removed)
        } else {
            value["net_available"] = json!(true);
            ev_tools::files::edit_counts(before, &after)
        };
        value["added"] = json!(added);
        value["removed"] = json!(removed);
        let mut notes = Vec::new();
        if gone {
            notes.push("It is gone now.");
        }
        if !chained {
            notes.push("It also changed outside this session between its changes.");
        }
        if !last.is_empty() && ev_tools::files::content_hash(&after) != *last {
            notes.push("It changed after this session last changed it.");
        }
        value["note"] = json!(notes.join(" "));
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_open_requires_real_directories_throughout_the_root() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("ev-skill-open-{}", new_id()));
        fs::create_dir_all(dir.join("parent/skill")).unwrap();
        let dir = fs::canonicalize(dir).unwrap();
        symlink(dir.join("parent/skill"), dir.join("skill-link")).unwrap();
        symlink(dir.join("parent"), dir.join("parent-link")).unwrap();
        // no file is opened: distinguish rejection of the directory component
        // from successful traversal followed by an absent leaf.
        let code = |root| {
            OpenFile::open_skill(dir.join(root).to_str().unwrap(), "absent")
                .err()
                .unwrap()
                .code
        };
        let observed = [
            code("parent/skill"),
            code("skill-link"),
            code("parent-link/skill"),
        ];
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(
            observed,
            [
                ErrorCode::NotFound,
                ErrorCode::Unavailable,
                ErrorCode::Unavailable
            ]
        );
    }

    #[test]
    fn accessible_reader_keeps_text_bounds_and_scoped_reader_policy() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let dir = std::env::temp_dir().join(format!("ev-accessible-{}", new_id()));
        fs::create_dir_all(dir.join("work/.git")).unwrap();
        fs::write(dir.join("work/.git/config"), "fixture").unwrap();
        fs::write(dir.join("outside"), "text").unwrap();
        symlink(&dir, dir.join("work/link")).unwrap();
        symlink(dir.join("outside"), dir.join("work/alias")).unwrap();
        let cwd = dir.join("work");
        let cwd = cwd.to_str().unwrap();
        for path in ["../outside", "link/outside", "alias", ".git/config"] {
            let target = accessible_target(cwd, path).unwrap();
            let file = OpenFile::captured(&target, path).unwrap().read().unwrap();
            assert_eq!(file["path"], path);
            assert!(read_file(cwd, path).is_err(), "scoped {path}");
        }
        // filesystem parent semantics apply after following the link.
        fs::create_dir(dir.join("sub")).unwrap();
        symlink(dir.join("sub"), dir.join("work/sub-link")).unwrap();
        assert_eq!(
            accessible_target(cwd, "sub-link/../outside").unwrap(),
            fs::canonicalize(dir.join("outside")).unwrap()
        );
        fs::write(dir.join("binary"), [0, 1]).unwrap();
        fs::write(dir.join("invalid"), [255]).unwrap();
        fs::write(dir.join("oversize"), vec![b'a'; MAX_FILE + 1]).unwrap();
        fs::write(dir.join("special"), "text").unwrap();
        fs::set_permissions(dir.join("special"), fs::Permissions::from_mode(0o4600)).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(dir.join("fifo"))
                .status()
                .unwrap()
                .success()
        );
        for name in ["binary", "invalid", "oversize", "special", "fifo", "work"] {
            let target = accessible_target(dir.to_str().unwrap(), name).unwrap();
            assert!(
                OpenFile::captured(&target, name)
                    .and_then(|mut f| f.read())
                    .is_err(),
                "{name}"
            );
        }
        assert!(accessible_target(cwd, "missing").is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn accessible_open_uses_captured_target_after_alias_changes() {
        let dir = std::env::temp_dir().join(format!("ev-captured-{}", new_id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("first"), "first").unwrap();
        fs::write(dir.join("second"), "second").unwrap();
        std::os::unix::fs::symlink(dir.join("first"), dir.join("alias")).unwrap();
        let target = accessible_target(dir.to_str().unwrap(), "alias").unwrap();
        fs::remove_file(dir.join("alias")).unwrap();
        std::os::unix::fs::symlink(dir.join("second"), dir.join("alias")).unwrap();
        let file = OpenFile::captured(&target, "alias")
            .unwrap()
            .read()
            .unwrap();
        assert_eq!(file["content"], "first");
        assert_eq!(file["path"], "alias");
        fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink(dir.join("second"), &target).unwrap();
        assert!(OpenFile::captured(&target, "alias").is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// Clients hold versions across an update of the server.
    #[test]
    fn versions_are_the_sha256_of_the_file_identity_and_bytes() {
        use sha2::{Digest as _, Sha256};
        use std::os::unix::fs::MetadataExt as _;
        let path = std::env::temp_dir().join(format!("ev-version-{}", new_id()));
        for length in [0, 1, 55, 56, 64, 70_000] {
            let bytes: Vec<u8> = (0..length).map(|n| b"line\n"[n % 5]).collect();
            fs::write(&path, &bytes).unwrap();
            let metadata = fs::metadata(&path).unwrap();
            let mut hash = Sha256::new();
            for n in [
                metadata.dev(),
                metadata.ino(),
                metadata.len(),
                metadata.mtime().cast_unsigned(),
                metadata.mtime_nsec().cast_unsigned(),
            ] {
                hash.update(n.to_le_bytes());
            }
            hash.update(&bytes);
            assert_eq!(
                file_version(&metadata, &bytes),
                format!("{:x}", hash.finalize())
            );
            assert_eq!(
                crate::blobs::sha256_hex(&bytes),
                format!("{:x}", Sha256::digest(&bytes))
            );
        }
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn version_detects_replacement_with_identical_bytes() {
        let dir = std::env::temp_dir().join(format!("ev-nativefile-{}", new_id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file"), "same").unwrap();
        let old = read_file(dir.to_str().unwrap(), "file").unwrap();
        fs::write(dir.join("next"), "same").unwrap();
        fs::rename(dir.join("next"), dir.join("file")).unwrap();
        let next = read_file(dir.to_str().unwrap(), "file").unwrap();
        assert_ne!(old["version"], next["version"]);
        fs::remove_dir_all(dir).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn editor_rejects_links_parent_and_git_paths() {
        let dir = std::env::temp_dir().join(format!("ev-nativefile-link-{}", new_id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file"), "same").unwrap();
        std::os::unix::fs::symlink(dir.join("file"), dir.join("link")).unwrap();
        for path in ["link", "../file", ".git/config", "/etc/passwd"] {
            assert!(read_file(dir.to_str().unwrap(), path).is_err(), "{path}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn editor_follows_a_linked_root_but_not_links_under_it() {
        let dir = std::env::temp_dir().join(format!("ev-nativefile-root-{}", new_id()));
        fs::create_dir_all(dir.join("real/sub")).unwrap();
        fs::write(dir.join("real/sub/file"), "text").unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("root")).unwrap();
        std::os::unix::fs::symlink(dir.join("real/sub"), dir.join("real/linked")).unwrap();
        let root = dir.join("root");
        let root = root.to_str().unwrap();
        assert_eq!(read_file(root, "sub/file").unwrap()["content"], "text");
        assert!(read_file(root, "linked/file").is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
