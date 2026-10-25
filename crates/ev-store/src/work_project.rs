//! Organizational projects, independent of Git resources and repository memory.
use crate::{Error, Result, fs, invalid};
use ev_protocol::WorkProject;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    #[serde(default)]
    legacy_imported: bool,
    projects: BTreeMap<String, WorkProject>,
    // retained even after deletion, so importing never resurrects a removed project.
    aliases: BTreeMap<String, String>,
    repositories: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Catalog {
    path: PathBuf,
}
impl Catalog {
    /// Import existing legacy aliases once, without modifying settings or journals.
    /// The first alias in lexical order owns a repository's mapping permanently.
    pub fn open(path: impl Into<PathBuf>, legacy: &crate::project::Catalog) -> Result<Self> {
        let catalog = Self { path: path.into() };
        let lock = catalog.lock()?;
        let mut data = catalog.read()?;
        if data.legacy_imported {
            return Ok(catalog);
        }
        for (alias, definition) in legacy.list()? {
            if data.aliases.contains_key(&alias) {
                continue;
            }
            let digest = Sha256::digest(
                format!("ev-legacy-project:{alias}:{}", definition.identity()).as_bytes(),
            );
            let id = crate::hex(&digest[..16]);
            if data.projects.contains_key(&id) {
                return Err(Error::Conflict("legacy project identity collision".into()));
            }
            data.projects.insert(
                id.clone(),
                WorkProject {
                    id: id.clone(),
                    name: alias.clone(),
                    description: None,
                },
            );
            data.aliases.insert(alias, id.clone());
            data.repositories.entry(definition.identity()).or_insert(id);
        }
        data.legacy_imported = true;
        catalog.write(&data)?;
        drop(lock);
        Ok(catalog)
    }
    fn lock(&self) -> Result<std::fs::File> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("catalog needs parent"))?;
        fs::private_dir(parent)?;
        let file = fs::open_file(
            &self.path.with_extension("lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        file.lock()?;
        Ok(file)
    }
    fn read(&self) -> Result<Data> {
        let bytes = match fs::read(&self.path, 4 << 20) {
            Ok(bytes) => bytes,
            Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Data::default());
            }
            Err(error) => return Err(error),
        };
        let data: Data = serde_json::from_value(fs::unique_json(&bytes)?)?;
        for (id, project) in &data.projects {
            validate(project)?;
            if id != &project.id {
                return Err(invalid("project catalog identity mismatch"));
            }
        }
        Ok(data)
    }
    fn write(&self, data: &Data) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(data)?;
        if bytes.len() > 4 << 20 {
            return Err(invalid("project catalog exceeds 4 MiB"));
        }
        fs::replace(&self.path, &bytes)
    }
    pub fn list(&self) -> Result<Vec<WorkProject>> {
        Ok(self.read()?.projects.into_values().collect())
    }
    pub fn get(&self, id: &str) -> Result<WorkProject> {
        self.read()?
            .projects
            .remove(id)
            .ok_or_else(|| Error::NotFound("no such organizational project".into()))
    }
    pub fn put(&self, next: WorkProject, previous: Option<&WorkProject>) -> Result<()> {
        validate(&next)?;
        let _lock = self.lock()?;
        let mut data = self.read()?;
        if data.projects.get(&next.id) != previous {
            return Err(Error::Conflict(
                "project changed; reload the catalog and retry".into(),
            ));
        }
        data.projects.insert(next.id.clone(), next);
        self.write(&data)
    }
    pub fn remove(&self, previous: &WorkProject) -> Result<()> {
        let _lock = self.lock()?;
        let mut data = self.read()?;
        if data.projects.get(&previous.id) != Some(previous) {
            return Err(Error::Conflict(
                "project changed; reload the catalog and retry".into(),
            ));
        }
        data.projects.remove(&previous.id);
        self.write(&data)
    }
    pub fn legacy_projects(&self) -> Result<BTreeMap<String, String>> {
        Ok(self.read()?.repositories)
    }
    pub fn legacy_project(&self, repository: &str) -> Result<Option<String>> {
        Ok(self.legacy_projects()?.get(repository).cloned())
    }
}
fn validate(project: &WorkProject) -> Result<()> {
    if !crate::valid_hex(&project.id, 32)
        || project.name.trim().is_empty()
        || project.name.len() > 256
        || project.name.chars().any(char::is_control)
        || project
            .description
            .as_ref()
            .is_some_and(|text| text.len() > 8192 || text.contains('\0'))
    {
        return Err(invalid(
            "project requires a 32-hex id, a name (1-256 bytes), and optional description (at most 8192 bytes)",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_ids_distinguish_repositories_across_servers() {
        let root = tempfile::tempdir().unwrap();
        let migrate = |directory: &str, repository: &str| {
            let home = root.path().join(directory);
            std::fs::create_dir(&home).unwrap();
            let settings = home.join("settings.json");
            std::fs::write(&settings, serde_json::json!({"projects":{"app":{"repository":repository,"base_branch":"main"}}}).to_string()).unwrap();
            // the catalog refuses settings others can read, whatever the umask.
            std::fs::set_permissions(
                &settings,
                std::os::unix::fs::PermissionsExt::from_mode(0o600),
            )
            .unwrap();
            let legacy = crate::project::Catalog::open(settings).unwrap();
            Catalog::open(home.join("catalog/catalog.json"), &legacy)
                .unwrap()
                .list()
                .unwrap()
                .pop()
                .unwrap()
                .id
        };
        let first = migrate("first", "https://example.com/one.git");
        let same = migrate("same", "https://example.com/one");
        let other = migrate("other", "https://example.com/two.git");
        assert_eq!(first, same);
        assert_ne!(first, other, "an alias is not a global project identity");
    }

    #[test]
    fn legacy_mapping_and_cas_are_durable_without_rewriting_settings() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        let bytes = br#"{"projects":{"z":{"repository":"https://example.com/a.git","base_branch":"main"},"a":{"repository":"https://example.com/a","base_branch":"main"}}}"#;
        std::fs::write(&path, bytes).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        let legacy = crate::project::Catalog::open(&path).unwrap();
        let store = Catalog::open(root.path().join("catalog/catalog.json"), &legacy).unwrap();
        let entries = store.list().unwrap();
        assert_eq!(entries.len(), 2);
        let first = entries.iter().find(|p| p.name == "a").unwrap();
        assert_eq!(
            store.legacy_project("example.com/a").unwrap(),
            Some(first.id.clone())
        );
        let mut next = first.clone();
        next.name = "renamed".into();
        next.description = Some("notes".into());
        store.put(next.clone(), Some(first)).unwrap();
        assert!(matches!(
            store.put(next.clone(), Some(first)),
            Err(Error::Conflict(_))
        ));
        let reopened = Catalog::open(root.path().join("catalog/catalog.json"), &legacy).unwrap();
        assert_eq!(reopened.get(&first.id).unwrap(), next);
        reopened.remove(&next).unwrap();
        assert_eq!(
            Catalog::open(root.path().join("catalog/catalog.json"), &legacy)
                .unwrap()
                .list()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let mut settings: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        settings["projects"]["new-resource"] =
            serde_json::json!({"repository":"https://example.com/new", "base_branch":"main"});
        std::fs::write(&path, serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(
            Catalog::open(root.path().join("catalog/catalog.json"), &legacy)
                .unwrap()
                .list()
                .unwrap()
                .len(),
            1
        );
    }
}
