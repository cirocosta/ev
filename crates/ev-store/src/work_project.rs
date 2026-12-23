//! The catalog of retired work projects. It is only read, so that the
//! sessions recorded in a project keep its name in their label.
use crate::{Error, Result, fs, invalid};
use serde::Deserialize;
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkProject {
    #[serde(default)]
    pub archived: bool,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Default, Deserialize)]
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
    pub fn list(&self) -> Result<Vec<WorkProject>> {
        Ok(self.read()?.projects.into_values().collect())
    }
    pub fn get(&self, id: &str) -> Result<WorkProject> {
        self.read()?
            .projects
            .remove(id)
            .ok_or_else(|| Error::NotFound("no such organizational project".into()))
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
        let id = "a".repeat(32);
        let first = serde_json::json!({"id":id,"name":"app","description":"existing notes"});
        let bytes = serde_json::to_vec(&serde_json::json!({
            "projects": { id.clone(): first },
            "legacy_imported": true,
            "aliases": { "app": id },
            "repositories": { "example.com/app": id }
        }))
        .unwrap();
        fs::replace(&path, &bytes).unwrap();
        let store = Catalog::open(&path);
        let project: WorkProject = serde_json::from_value(first).unwrap();
        assert_eq!(store.list().unwrap(), std::slice::from_ref(&project));
        assert_eq!(store.get(&id).unwrap(), project);
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "reads do not migrate");
    }

    #[test]
    fn compatibility_keeps_catalog_validation_strict() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("catalog.json");
        let store = Catalog::open(&path);
        assert_eq!(store.list().unwrap(), []);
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
}
