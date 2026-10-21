use super::model::{self, Overrides};
use std::path::{Path, PathBuf};

pub struct Snapshot {
    pub path: PathBuf,
    pub bytes: Option<Vec<u8>>,
    pub values: Overrides,
}

pub fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Cannot read shortcuts: {error}. Retry loading.")),
    }
}

pub fn load(path: &Path) -> Result<Snapshot, String> {
    let bytes = read(path)?;
    let values = model::decode(bytes.as_deref())?;
    Ok(Snapshot {
        path: path.to_path_buf(),
        bytes,
        values,
    })
}

pub fn save(path: &Path, previous: Option<&[u8]>, values: Overrides) -> Result<Snapshot, String> {
    model::validate(&values)?;
    if read(path)?.as_deref() != previous {
        return Err("Shortcuts changed on disk. Reload before saving again.".into());
    }
    let bytes = serde_json::to_vec_pretty(&values).map_err(|e| e.to_string())?;
    let parent = path.parent().ok_or("Shortcuts path has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, &bytes).map_err(|e| e.to_string())?;
    // recheck after writing; this is external-change detection, not cross-process CAS.
    if read(path)?.as_deref() != previous {
        let _ = std::fs::remove_file(&temporary);
        return Err("Shortcuts changed on disk. Reload before saving again.".into());
    }
    std::fs::rename(&temporary, path).map_err(|e| e.to_string())?;
    Ok(Snapshot {
        path: path.to_path_buf(),
        bytes: Some(bytes),
        values,
    })
}
