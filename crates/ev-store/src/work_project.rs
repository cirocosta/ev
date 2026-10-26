//! Organizational projects, independent of Git resources and repository memory.
use crate::{Error, Result, fs, invalid};
use ev_protocol::WorkProject;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    projects: BTreeMap<String, WorkProject>,
}

#[derive(Clone, Debug)]
pub struct Catalog {
    path: PathBuf,
}
impl Catalog {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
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
        let mut value = fs::unique_json(&bytes)?;
        // older catalogs retain importer bookkeeping that no longer defines identity.
        if let Some(object) = value.as_object_mut() {
            for field in ["legacy_imported", "aliases", "repositories"] {
                object.remove(field);
            }
        }
        let data: Data = serde_json::from_value(value)?;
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
    fn retired_import_metadata_does_not_block_existing_catalogs() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("catalog/catalog.json");
        fs::private_dir(path.parent().unwrap()).unwrap();
        let first = WorkProject {
            id: "a".repeat(32),
            name: "app".into(),
            description: Some("existing notes".into()),
        };
        let bytes = serde_json::to_vec(&serde_json::json!({
            "projects": { first.id.clone(): first },
            "legacy_imported": true,
            "aliases": { "app": first.id },
            "repositories": { "example.com/app": first.id }
        }))
        .unwrap();
        fs::replace(&path, &bytes).unwrap();
        let store = Catalog::open(&path);
        assert_eq!(store.list().unwrap(), std::slice::from_ref(&first));
        assert_eq!(store.get(&first.id).unwrap(), first);
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "reads do not migrate");

        let mut next = first.clone();
        next.name = "renamed".into();
        store.put(next.clone(), Some(&first)).unwrap();
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            stored,
            serde_json::json!({"projects": { next.id.clone(): next }})
        );
        let reopened = Catalog::open(&path);
        assert_eq!(reopened.get(&first.id).unwrap(), next);
        reopened.remove(&next).unwrap();
        assert_eq!(Catalog::open(&path).list().unwrap(), []);
    }

    #[test]
    fn compatibility_keeps_catalog_validation_strict() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("catalog.json");
        let store = Catalog::open(&path);
        for bytes in [
            r#"{"projects":{},"unexpected":{}}"#,
            r#"{"aliases":{}}"#,
            r#"{"projects":{},"aliases":{},"aliases":{}}"#,
            r#"{"projects":{"wrong-id":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","name":"app"}},"aliases":{}}"#,
            r#"{"projects":{"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","name":""}},"aliases":{}}"#,
        ] {
            fs::replace(&path, bytes.as_bytes()).unwrap();
            assert!(store.list().is_err(), "accepted invalid catalog: {bytes}");
        }
    }

    #[test]
    fn changes_compare_and_swap_durably() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("catalog/catalog.json");
        let store = Catalog::open(&path);
        assert_eq!(store.list().unwrap(), []);
        let first = WorkProject {
            id: "a".repeat(32),
            name: "app".into(),
            description: None,
        };
        store.put(first.clone(), None).unwrap();
        assert!(matches!(
            store.put(first.clone(), None),
            Err(Error::Conflict(_))
        ));
        let mut next = first.clone();
        next.name = "renamed".into();
        next.description = Some("notes".into());
        store.put(next.clone(), Some(&first)).unwrap();
        assert!(matches!(
            store.put(next.clone(), Some(&first)),
            Err(Error::Conflict(_))
        ));
        let reopened = Catalog::open(&path);
        assert_eq!(reopened.get(&first.id).unwrap(), next);
        assert!(matches!(reopened.remove(&first), Err(Error::Conflict(_))));
        reopened.remove(&next).unwrap();
        assert_eq!(Catalog::open(&path).list().unwrap(), []);
        assert!(matches!(
            Catalog::open(&path).get(&first.id),
            Err(Error::NotFound(_))
        ));
    }
}
