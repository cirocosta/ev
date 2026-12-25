//! The named catalog belongs to the server account, not the project cwd.
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{Read as _, Write as _},
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

use ev_protocol::assistants::{
    AssistantConfig, AssistantId, CreateAssistant, MAX_ASSISTANT_INSTRUCTIONS, NamedAssistantId,
    RenameAssistant, SaveAssistantInstructions,
};
use rustix::fs::{self as at, AtFlags, Dir, Mode, OFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::owner;
use crate::{ErrorCode, Manager, Result, SessionError, Value, lock, text};

const MANIFEST: &str = "assistant.json";
const INSTRUCTIONS: &str = "AGENTS.md";
const MAX_MANIFEST: usize = 64 << 10;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Project {
    pub(super) path: String,
    device: u64,
    inode: u64,
}

impl Project {
    fn pin(path: &str) -> Result<Self> {
        let path = Path::new(path);
        if !path.is_absolute() || path.as_os_str().len() > 4096 {
            return Err(SessionError::invalid(
                "assistant project must be an absolute directory",
            ));
        }
        let path = path.canonicalize().map_err(|_| project_unavailable())?;
        let meta = project_metadata(&path)?;
        Ok(Self {
            path: path
                .into_os_string()
                .into_string()
                .map_err(|_| project_unavailable())?,
            device: meta.dev(),
            inode: meta.ino(),
        })
    }

    pub(super) fn verify(&self) -> Result<()> {
        let path = Path::new(&self.path);
        if !path.is_absolute() || path.canonicalize().ok().as_deref() != Some(path) {
            return Err(project_unavailable());
        }
        let meta = project_metadata(path)?;
        if (meta.dev(), meta.ino()) != (self.device, self.inode) {
            return Err(project_unavailable());
        }
        Ok(())
    }
}

fn project_metadata(path: &Path) -> Result<fs::Metadata> {
    let fd = at::open(path, directory_flags(), Mode::empty()).map_err(|_| project_unavailable())?;
    // A readable directory without search permission is not a usable cwd.
    at::accessat(&fd, ".", at::Access::EXEC_OK, AtFlags::EACCESS)
        .map_err(|_| project_unavailable())?;
    File::from(fd).metadata().map_err(|_| project_unavailable())
}

fn project_unavailable() -> SessionError {
    SessionError::conflict("assistant project directory is unavailable or changed")
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    id: NamedAssistantId,
    name: String,
    project: Option<Project>,
    // Immutable receipt for the original request, even after either save.
    created: String,
}

pub(super) struct Stored {
    manifest: Manifest,
    pub(super) config: AssistantConfig,
}

impl Stored {
    pub(super) fn project(&self) -> Option<&Project> {
        self.manifest.project.as_ref()
    }
}

#[derive(Serialize)]
pub struct CatalogEntry {
    pub config: AssistantConfig,
    pub current: Option<std::sync::Arc<Value>>,
}

impl Manager {
    fn catalog_root(&self, create: bool) -> Result<File> {
        let config = &self.config.config_directory;
        if create {
            fs::create_dir_all(config)?;
        }
        let home = File::from(
            at::open(config, directory_flags(), Mode::empty()).map_err(directory_error)?,
        );
        if create {
            match at::mkdirat(&home, "assistants", Mode::RWXU) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => (),
                Err(err) => return Err(io(err).into()),
            }
            // an earlier create may have published the directory but failed its sync
            home.sync_all()?;
        }
        private_dir(&home, "assistants")
    }

    /// Read config and passive chapter rows; never load a session or create a directory.
    /// An assistant that cannot be read is left out with a log line, so that
    /// one damaged directory does not hide the others.
    pub fn assistant_catalog(&self) -> Result<Vec<CatalogEntry>> {
        let mut unreadable = lock(&self.assistant_catalog);
        let root = match self.catalog_root(false) {
            Ok(root) => root,
            Err(error) if error.code == ErrorCode::NotFound => {
                unreadable.clear();
                return Ok(Vec::new());
            }
            Err(error) => return Err(error),
        };
        let mut configs = Vec::new();
        let mut failed = HashSet::new();
        for entry in Dir::read_from(&root).map_err(io)? {
            let entry = entry.map_err(io)?;
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            let Ok(id) = NamedAssistantId::try_from(name.to_owned()) else {
                continue;
            };
            match private_dir(&root, name).and_then(|dir| read_stored(&dir, &id)) {
                Ok(stored) => configs.push(stored.config),
                // clients poll the catalog: say each reason only once.
                Err(error) => {
                    if unreadable.get(&id) != Some(&error.message) {
                        eprintln!("ev: could not read assistant {id}: {}", error.message);
                        unreadable.insert(id.clone(), error.message);
                    }
                    failed.insert(id);
                }
            }
        }
        // forget what was repaired or deleted, once the whole scan says so.
        unreadable.retain(|id, _| failed.contains(id));
        if configs.is_empty() {
            return Ok(Vec::new());
        }
        let mut latest = HashMap::new();
        for row in self.list_shared()? {
            if let Some(AssistantId::Named(id)) = owner(&row) {
                let chapter = row["assistant"]["chapter"].as_u64().unwrap_or_default();
                let entry = latest.entry(id).or_insert_with(|| (chapter, row.clone()));
                if chapter > entry.0 {
                    *entry = (chapter, row);
                }
            }
        }
        configs.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(configs
            .into_iter()
            .map(|config| {
                let current = latest
                    .remove(&config.id)
                    .map(|(_, row)| row)
                    .filter(|row| text(row, "status") != "closed" && row.get("damaged").is_none());
                CatalogEntry { config, current }
            })
            .collect())
    }

    pub fn create_assistant(&self, request: &CreateAssistant) -> Result<AssistantConfig> {
        let _guard = lock(&self.assistant_catalog);
        let name = validate_name(&request.name)?;
        validate_instructions(&request.instructions)?;
        let created = hash(&serde_json::to_vec(request)?, &[]);
        let root = self.catalog_root(true)?;
        let id = &request.id;
        let reconcile = |dir: &File| {
            let stored = read_stored(dir, id)?;
            if stored.manifest.created != created {
                return Err(SessionError::conflict(
                    "assistant ID belongs to a different create request",
                ));
            }
            Ok(stored.config)
        };
        match private_dir(&root, id.as_str()) {
            Ok(dir) => {
                let config = reconcile(&dir)?;
                root.sync_all()?;
                return Ok(config);
            }
            Err(error) if error.code == ErrorCode::NotFound => (),
            Err(error) => return Err(error),
        }
        let project = request.project.as_deref().map(Project::pin).transpose()?;
        let manifest = Manifest {
            id: id.clone(),
            name,
            project,
            created: created.clone(),
        };
        let bytes = serde_json::to_vec(&manifest)?;
        let stage = format!(".create-{}", crate::new_id());
        at::mkdirat(&root, &stage, Mode::RWXU).map_err(io)?;
        let dir = private_dir(&root, &stage)?;
        let mut renamed = false;
        let publish = (|| -> Result<()> {
            create_file(&dir, MANIFEST, &bytes)?;
            create_file(&dir, INSTRUCTIONS, request.instructions.as_bytes())?;
            dir.sync_all()?;
            at::renameat_with(
                &root,
                &stage,
                &root,
                id.as_str(),
                at::RenameFlags::NOREPLACE,
            )
            .map_err(io)?;
            renamed = true;
            root.sync_all()?;
            Ok(())
        })();
        if !renamed {
            let _ = at::unlinkat(&dir, MANIFEST, AtFlags::empty());
            let _ = at::unlinkat(&dir, INSTRUCTIONS, AtFlags::empty());
            let _ = at::unlinkat(&root, &stage, AtFlags::REMOVEDIR);
        }
        if let Ok(dir) = private_dir(&root, id.as_str()) {
            let config = reconcile(&dir)?;
            if publish.is_err() {
                // visibility is not a durable receipt
                root.sync_all()?;
            }
            Ok(config)
        } else {
            publish?;
            Err(SessionError::conflict(
                "published assistant directory is unavailable",
            ))
        }
    }

    pub fn rename_assistant(
        &self,
        id: &NamedAssistantId,
        request: &RenameAssistant,
    ) -> Result<AssistantConfig> {
        let name = validate_name(&request.name)?;
        self.edit_assistant(id, &request.revision, |stored| {
            stored.manifest.name = name;
            Ok((MANIFEST, serde_json::to_vec(&stored.manifest)?))
        })
    }

    pub fn save_assistant_instructions(
        &self,
        id: &NamedAssistantId,
        request: &SaveAssistantInstructions,
    ) -> Result<AssistantConfig> {
        validate_instructions(&request.instructions)?;
        self.edit_assistant(id, &request.revision, |_| {
            Ok((INSTRUCTIONS, request.instructions.as_bytes().to_vec()))
        })
    }

    fn edit_assistant(
        &self,
        id: &NamedAssistantId,
        expected: &str,
        edit: impl FnOnce(&mut Stored) -> Result<(&'static str, Vec<u8>)>,
    ) -> Result<AssistantConfig> {
        let _guard = lock(&self.assistant_catalog);
        let dir = private_dir(&self.catalog_root(false)?, id.as_str())?;
        let mut stored = read_stored(&dir, id)?;
        if stored.config.revision != expected {
            return Err(SessionError {
                reason: Some("assistant_revision_mismatch"),
                ..SessionError::conflict("assistant configuration changed; reload before saving")
            });
        }
        let (file, bytes) = edit(&mut stored)?;
        let temp = format!(".save-{}", crate::new_id());
        let publish = (|| -> Result<()> {
            create_file(&dir, &temp, &bytes)?;
            at::renameat(&dir, &temp, &dir, file).map_err(io)?;
            dir.sync_all()?;
            Ok(())
        })();
        if let Err(error) = publish {
            let _ = at::unlinkat(&dir, &temp, AtFlags::empty());
            // An error after rename does not prove the save failed.
            if read_file(&dir, file, MAX_MANIFEST.max(MAX_ASSISTANT_INSTRUCTIONS))
                .as_deref()
                .ok()
                != Some(&bytes)
            {
                return Err(error);
            }
            // seeing the new bytes only proves the rename was visible
            dir.sync_all()?;
        }
        Ok(read_stored(&dir, id)?.config)
    }

    /// Caller holds the catalog lock when the read belongs to a wider operation.
    pub(super) fn named_config(&self, id: &NamedAssistantId) -> Result<Stored> {
        read_stored(&private_dir(&self.catalog_root(false)?, id.as_str())?, id)
    }

    pub(super) fn named_instruction_path(&self, id: &NamedAssistantId) -> PathBuf {
        self.config
            .config_directory
            .join("assistants")
            .join(id.as_str())
            .join(INSTRUCTIONS)
    }
}

fn io(error: rustix::io::Errno) -> std::io::Error {
    error.into()
}

fn directory_error(error: rustix::io::Errno) -> SessionError {
    if error == rustix::io::Errno::NOENT {
        SessionError::not_found()
    } else {
        io(error).into()
    }
}

fn directory_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW
}

fn private_dir(parent: &File, name: &str) -> Result<File> {
    let dir = File::from(
        at::openat(parent, name, directory_flags(), Mode::empty()).map_err(directory_error)?,
    );
    if dir.metadata()?.mode() & 0o777 != 0o700 {
        return Err(SessionError::invalid(
            "assistant catalog directory must have mode 0700",
        ));
    }
    Ok(dir)
}

fn read_file(dir: &File, name: &str, limit: usize) -> Result<Vec<u8>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(at::openat(dir, name, flags, Mode::empty()).map_err(io)?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > limit as u64 {
        return Err(SessionError::invalid(
            "assistant configuration file is not a bounded regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(SessionError::invalid(
            "assistant configuration file is too large",
        ));
    }
    Ok(bytes)
}

fn create_file(dir: &File, name: &str, bytes: &[u8]) -> Result<()> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
    let mut file = File::from(at::openat(dir, name, flags, Mode::RUSR | Mode::WUSR).map_err(io)?);
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn read_stored(dir: &File, id: &NamedAssistantId) -> Result<Stored> {
    let bytes = read_file(dir, MANIFEST, MAX_MANIFEST)?;
    let raw = read_file(dir, INSTRUCTIONS, MAX_ASSISTANT_INSTRUCTIONS)?;
    let revision = hash(&bytes, &raw);
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    if &manifest.id != id {
        return Err(SessionError::invalid(
            "assistant directory does not match its manifest ID",
        ));
    }
    let config = AssistantConfig {
        id: id.clone(),
        name: validate_name(&manifest.name)?,
        project: manifest
            .project
            .as_ref()
            .map(|project| project.path.clone()),
        instructions: String::from_utf8(raw)
            .map_err(|_| SessionError::invalid("assistant instructions are not UTF-8"))?,
        revision,
    };
    Ok(Stored { manifest, config })
}

fn hash(manifest: &[u8], instructions: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update((manifest.len() as u64).to_le_bytes());
    digest.update(manifest);
    digest.update(instructions);
    format!("{:x}", digest.finalize())
}

fn validate_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(SessionError::invalid(
            "assistant name must be 1 to 128 bytes without control characters",
        ));
    }
    Ok(name.to_owned())
}

fn validate_instructions(text: &str) -> Result<()> {
    if text.len() > MAX_ASSISTANT_INSTRUCTIONS {
        Err(SessionError::invalid(
            "assistant instructions exceed 65536 bytes",
        ))
    } else {
        Ok(())
    }
}
