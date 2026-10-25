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
    fn changes_compare_and_swap_durably() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("catalog/catalog.json");
        let store = Catalog::open(&path);
        assert!(store.list().unwrap().is_empty());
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
        assert!(Catalog::open(&path).list().unwrap().is_empty());
        assert!(matches!(
            Catalog::open(&path).get(&first.id),
            Err(Error::NotFound(_))
        ));
    }
}
