//! Revisioned configured Git sources, independent of the legacy project catalog.
//!
//! The ledger retains removals permanently. Callers supply executing-server
//! configuration authority; attachment approval does not grant that authority.
use crate::{Error, Result, fs, invalid};
use ev_protocol::{AttachRequest, GitSource, SourceMutation, check_attachment_source};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs::File, path::PathBuf};

const MAX_BYTES: u64 = 4 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRecord {
    pub source: GitSource,
    pub removed: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    mutations: Vec<SourceMutation>,
}

/// A private directory containing an atomically replaced mutation ledger and a
/// stable lock inode. Independent handles/processes serialize read/compare/write.
#[derive(Debug, Clone)]
pub struct Catalog {
    directory: PathBuf,
}

impl Catalog {
    pub fn open(directory: impl Into<PathBuf>) -> Result<Self> {
        let directory = directory.into();
        if !directory.is_absolute() {
            return Err(invalid("Git source store requires an absolute directory"));
        }
        fs::private_dir(&directory)?;
        let catalog = Self {
            directory: std::fs::canonicalize(directory)?,
        };
        let _lock = catalog.lock()?;
        catalog.read()?;
        fs::sync(&catalog.directory)?;
        if let Some(parent) = catalog.directory.parent() {
            fs::sync(parent)?;
        }
        Ok(catalog)
    }

    fn lock(&self) -> Result<File> {
        fs::private_dir(&self.directory)?;
        let lock = fs::open_file(
            &self.directory.join("catalog.lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        lock.lock()?;
        Ok(lock)
    }

    fn read(&self) -> Result<(Ledger, BTreeMap<String, SourceRecord>)> {
        let bytes = match fs::read(&self.directory.join("catalog.json"), MAX_BYTES) {
            Ok(bytes) => bytes,
            Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Ledger::default(), BTreeMap::new()));
            }
            Err(error) => return Err(error),
        };
        let ledger: Ledger = serde_json::from_value(fs::unique_json(&bytes)?)?;
        let mut records = BTreeMap::new();
        for mutation in &ledger.mutations {
            apply(&mut records, mutation)?;
        }
        Ok((ledger, records))
    }

    /// Removed sources are absent from discovery but retained by `inspect`.
    pub fn list(&self) -> Result<Vec<GitSource>> {
        let _lock = self.lock()?;
        Ok(self
            .read()?
            .1
            .into_values()
            .filter(|record| !record.removed)
            .map(|record| record.source)
            .collect())
    }

    pub fn get(&self, id: &str) -> Result<GitSource> {
        let record = self.inspect(id)?;
        if record.removed {
            return Err(Error::NotFound(
                "source removed; acquisition is forbidden".into(),
            ));
        }
        Ok(record.source)
    }

    /// Inspection never acquires Git data and includes retained tombstones.
    pub fn inspect(&self, id: &str) -> Result<SourceRecord> {
        let _lock = self.lock()?;
        self.read()?
            .1
            .remove(id)
            .ok_or_else(|| Error::NotFound("Git source not found".into()))
    }

    /// Revalidate the concrete approved snapshot immediately before admission.
    pub fn check_admission(&self, request: &AttachRequest) -> Result<()> {
        let _lock = self.lock()?;
        let (_, records) = self.read()?;
        let current = records
            .get(&request.source.id)
            .filter(|record| !record.removed)
            .map(|record| &record.source);
        check_attachment_source(request, current).map_err(Error::Conflict)
    }

    /// Accepted snapshots survive edits, but not removal. The acquisition owner
    /// calls this at each safe checkpoint before starting another Git effect.
    pub fn check_acquisition(&self, source_id: &str) -> Result<()> {
        self.get(source_id).map(|_| ())
    }

    pub fn mutate(&self, mutation: SourceMutation, administrator: bool) -> Result<SourceRecord> {
        // deny before creating even a lock file on the administration path.
        if !administrator {
            return Err(invalid(
                "source configuration requires server-account authority",
            ));
        }
        let _lock = self.lock()?;
        let (mut ledger, mut records) = self.read()?;
        let id = mutation_id(&mutation).to_owned();
        apply(&mut records, &mutation)?;
        ledger.mutations.push(mutation);
        let bytes = serde_json::to_vec(&ledger)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(invalid(
                "Git source ledger exceeds 4 MiB; removals cannot be discarded",
            ));
        }
        // do not cache a result: rename/fsync failure may have published bytes.
        // the next request rereads the ledger under the same stable lock.
        fs::replace(&self.directory.join("catalog.json"), &bytes)?;
        Ok(records
            .remove(&id)
            .expect("applied mutation retains its identity"))
    }
}

fn mutation_id(mutation: &SourceMutation) -> &str {
    match mutation {
        SourceMutation::Create { source } | SourceMutation::Update { source, .. } => &source.id,
        SourceMutation::Remove { id, .. } => id,
    }
}

fn apply(records: &mut BTreeMap<String, SourceRecord>, mutation: &SourceMutation) -> Result<()> {
    let id = mutation_id(mutation);
    let previous = records.get(id);
    if previous.is_some_and(|record| record.removed) {
        return Err(Error::Conflict(
            "source identity was removed permanently".into(),
        ));
    }
    mutation
        .validate(previous.map(|record| &record.source), true)
        .map_err(Error::Conflict)?;
    match mutation {
        SourceMutation::Create { source } | SourceMutation::Update { source, .. } => {
            validate_source(source)?;
            if records.values().any(|record| {
                !record.removed
                    && record.source.id != source.id
                    && record.source.alias == source.alias
            }) {
                return Err(Error::Conflict("Git source alias already exists".into()));
            }
            records.insert(
                id.into(),
                SourceRecord {
                    source: source.clone(),
                    removed: false,
                },
            );
        }
        SourceMutation::Remove { .. } => {
            records
                .get_mut(id)
                .expect("validated existing source")
                .removed = true;
        }
    }
    Ok(())
}

fn validate_source(source: &GitSource) -> Result<()> {
    // the protocol checks the credential-free wire contract; URL parsing and
    // bounded fields additionally protect the persistent administration boundary.
    source.validate().map_err(Error::Invalid)?;
    if source.id.len() > 128
        || !crate::project::valid_alias(&source.alias)
        || source.endpoint.len() > 8192
        || source.default_branch.len() > 1024
        || !crate::project::valid_branch(&source.default_branch)
        || source.id.chars().any(char::is_control)
    {
        return Err(invalid("invalid or oversized Git source fields"));
    }
    let endpoint = url::Url::parse(&source.endpoint)
        .map_err(|_| invalid("source requires a sanitized network endpoint"))?;
    if !matches!(endpoint.scheme(), "https" | "ssh")
        || endpoint.host_str().is_none()
        || endpoint.path().is_empty()
        || endpoint.path() == "/"
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(invalid(
            "source requires a sanitized network repository endpoint",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    fn private_temp() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        temp
    }

    fn source() -> GitSource {
        GitSource {
            id: "source-1".into(),
            revision: 1,
            alias: "api".into(),
            endpoint: "https://example.com/api.git".into(),
            default_branch: "main".into(),
        }
    }
    fn create(catalog: &Catalog) {
        catalog
            .mutate(SourceMutation::Create { source: source() }, true)
            .unwrap();
    }
    fn request() -> AttachRequest {
        AttachRequest {
            operation: "op".into(),
            source: source(),
            server: "server".into(),
            branch: "main".into(),
            destination: "api".into(),
        }
    }

    #[test]
    fn revisions_snapshots_and_tombstones_survive_reopen() {
        let temp = private_temp();
        let catalog = Catalog::open(temp.path()).unwrap();
        create(&catalog);
        catalog.check_admission(&request()).unwrap();
        let mut updated = source();
        updated.revision = 2;
        updated.alias = "renamed".into();
        updated.endpoint = "https://example.com/other.git".into();
        catalog
            .mutate(
                SourceMutation::Update {
                    expected_revision: 1,
                    source: updated.clone(),
                },
                true,
            )
            .unwrap();
        assert!(catalog.check_admission(&request()).is_err());
        catalog.check_acquisition(&source().id).unwrap();
        assert_eq!(request().source, source());
        assert!(
            catalog
                .mutate(
                    SourceMutation::Remove {
                        id: source().id,
                        expected_revision: 1
                    },
                    true
                )
                .is_err()
        );
        catalog
            .mutate(
                SourceMutation::Remove {
                    id: source().id,
                    expected_revision: 2,
                },
                true,
            )
            .unwrap();
        let reopened = Catalog::open(temp.path()).unwrap();
        assert_eq!(reopened.list().unwrap(), Vec::<GitSource>::new());
        assert_eq!(
            reopened.inspect(&source().id).unwrap(),
            SourceRecord {
                source: updated.clone(),
                removed: true
            }
        );
        assert!(reopened.check_acquisition(&source().id).is_err());
        assert!(reopened.check_admission(&request()).is_err());
        assert!(
            reopened
                .mutate(SourceMutation::Create { source: source() }, true)
                .is_err()
        );
        updated.revision = 3;
        assert!(
            reopened
                .mutate(
                    SourceMutation::Update {
                        expected_revision: 2,
                        source: updated
                    },
                    true
                )
                .is_err()
        );
    }

    #[test]
    fn authority_invalid_endpoints_and_alias_collisions_have_no_publication() {
        let temp = private_temp();
        let catalog = Catalog::open(temp.path()).unwrap();
        assert!(
            catalog
                .mutate(SourceMutation::Create { source: source() }, false)
                .is_err()
        );
        assert!(!temp.path().join("catalog.json").exists());
        for endpoint in [
            "/tmp/repo",
            "file:///tmp/repo",
            "git@example.com:repo",
            "https://secret@example.com/repo",
            "ssh://user@example.com/repo",
            "https://example.com/repo?secret=x",
            "https://",
            "https://example.com",
            "ssh://example.com:bad/repo",
        ] {
            let mut invalid = source();
            invalid.endpoint = endpoint.into();
            assert!(
                catalog
                    .mutate(SourceMutation::Create { source: invalid }, true)
                    .is_err(),
                "{endpoint}"
            );
            assert!(!temp.path().join("catalog.json").exists());
        }
        create(&catalog);
        let mut duplicate = source();
        duplicate.id = "source-2".into();
        assert!(
            catalog
                .mutate(SourceMutation::Create { source: duplicate }, true)
                .is_err()
        );
        assert_eq!(catalog.list().unwrap(), vec![source()]);
    }

    #[test]
    fn independent_handles_compare_revision_under_one_lock() {
        let temp = private_temp();
        let catalog = Catalog::open(temp.path()).unwrap();
        create(&catalog);
        let barrier = Arc::new(Barrier::new(3));
        let workers: Vec<_> = (0..2)
            .map(|index| {
                let catalog = Catalog::open(temp.path()).unwrap();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let mut next = source();
                    next.revision = 2;
                    next.alias = format!("api-{index}");
                    barrier.wait();
                    catalog.mutate(
                        SourceMutation::Update {
                            expected_revision: 1,
                            source: next,
                        },
                        true,
                    )
                })
            })
            .collect();
        barrier.wait();
        let successes = workers
            .into_iter()
            .filter_map(|worker| worker.join().unwrap().ok())
            .count();
        assert_eq!(successes, 1);
        assert_eq!(catalog.get(&source().id).unwrap().revision, 2);
    }

    #[test]
    fn incomplete_or_invalid_ledger_never_becomes_empty_catalog() {
        let temp = private_temp();
        let catalog = Catalog::open(temp.path()).unwrap();
        create(&catalog);
        let path = temp.path().join("catalog.json");
        for bytes in [
            b"{\"mutations\":[".as_slice(),
            b"{\"mutations\":[],\"mutations\":[]}",
            b"{\"mutations\":[{\"action\":\"remove\",\"id\":\"absent\",\"expected_revision\":1}]}",
        ] {
            fs::replace(&path, bytes).unwrap();
            assert!(Catalog::open(temp.path()).is_err());
            assert!(catalog.list().is_err());
        }
    }

    #[test]
    fn unpublished_temporary_file_is_ignored_after_crash() {
        let temp = private_temp();
        let catalog = Catalog::open(temp.path()).unwrap();
        create(&catalog);
        std::fs::write(
            temp.path().join(".ev-store-interrupted"),
            b"partial replacement",
        )
        .unwrap();
        assert_eq!(
            Catalog::open(temp.path()).unwrap().list().unwrap(),
            vec![source()]
        );
    }

    #[test]
    fn symlinked_catalog_and_lock_are_rejected() {
        use std::os::unix::fs::symlink;
        let temp = private_temp();
        let outside = tempfile::NamedTempFile::new().unwrap();
        let catalog = Catalog::open(temp.path()).unwrap();
        symlink(outside.path(), temp.path().join("catalog.json")).unwrap();
        assert!(catalog.list().is_err());
        std::fs::remove_file(temp.path().join("catalog.json")).unwrap();
        std::fs::remove_file(temp.path().join("catalog.lock")).unwrap();
        symlink(outside.path(), temp.path().join("catalog.lock")).unwrap();
        assert!(catalog.list().is_err());
    }
}
