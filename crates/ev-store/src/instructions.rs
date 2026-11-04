//! Capture bounded AGENTS.md sources once at session creation. Managed sessions
//! read only global and workspace-local instructions, never state ancestors.
use crate::{Result, invalid};
use cap_std::fs::OpenOptionsExt as _;
use serde::{Deserialize, Serialize};
use std::{
    fmt::Write as _,
    fs::OpenOptions,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const MAX_FILE: u64 = 64 << 10;
const MAX_TOTAL: usize = 256 << 10;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub path: String,
    pub text: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Discovery {
    pub instructions: String,
    pub instruction_sources: Vec<Source>,
}

pub fn discover(cwd: &Path, home: &Path, config: &Path) -> Result<Discovery> {
    if !cwd.is_absolute() {
        return Err(invalid("session working directory must be absolute"));
    }
    let mut paths = Vec::new();
    let mut directory = cwd;
    while directory != home {
        paths.push(directory.join("AGENTS.md"));
        let Some(parent) = directory.parent() else {
            break;
        };
        directory = parent;
    }
    if !config.as_os_str().is_empty() {
        paths.push(config.join("AGENTS.md"));
    }
    paths.reverse();
    Ok(read_sources(paths))
}

pub fn discover_managed(workspace: &Path, config: &Path) -> Result<Discovery> {
    let mut result = read_sources(if config.as_os_str().is_empty() {
        Vec::new()
    } else {
        vec![config.join("AGENTS.md")]
    });
    let path = workspace.join("AGENTS.md");
    let Ok(resolved) = std::fs::canonicalize(&path) else {
        return Ok(result);
    };
    let root = std::fs::canonicalize(workspace)?;
    if !resolved.starts_with(&root) {
        return Ok(result);
    }
    // use an opened directory capability to prevent parent and final symlink
    // swaps from escaping the managed workspace between validation and open.
    let directory = cap_std::fs::Dir::open_ambient_dir(&root, cap_std::ambient_authority())?;
    let mut options = cap_std::fs::OpenOptions::new();
    options.read(true);
    options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed());
    let file = match directory.open_with("AGENTS.md", &options) {
        Ok(file) => file.into_std(),
        Err(_) => return Ok(result),
    };
    add_source(&mut result, &path, read_instruction(file), &mut false);
    result.instructions = result.instructions.trim().into();
    Ok(result)
}
fn read_sources(paths: Vec<PathBuf>) -> Discovery {
    let mut result = Discovery::default();
    let mut full = false;
    for path in paths {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
            .open(&path);
        if let Ok(file) = file {
            add_source(&mut result, &path, read_instruction(file), &mut full);
        }
    }
    result.instructions = result.instructions.trim().into();
    result
}
fn read_instruction(file: std::fs::File) -> Result<String> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE {
        return Err(invalid(
            "instruction file must be regular and at most 65536 bytes",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(invalid("instruction file exceeds 65536 bytes"));
    }
    String::from_utf8(bytes).map_err(|_| invalid("instruction file is not UTF-8"))
}
/// Adds a file's instructions, or says why they are missing: the user reads
/// the sources and the model the instructions. Past the total bound no later
/// file is added, even one that would fit.
fn add_source(result: &mut Discovery, path: &Path, read: Result<String>, full: &mut bool) {
    let why = match read {
        Ok(text) if !*full && append_source(result, path, &text) => return,
        Ok(_) => {
            *full = true;
            format!("instructions exceed {MAX_TOTAL} bytes in total")
        }
        Err(error) => error.to_string(),
    };
    let path = path.to_string_lossy().into_owned();
    let _ = write!(
        result.instructions,
        "Skipped instruction file {path}: {why}\n\n"
    );
    result.instruction_sources.push(Source {
        path,
        text: format!("[skipped: {why}]"),
    });
}
fn append_source(result: &mut Discovery, path: &Path, text: &str) -> bool {
    if text.is_empty() {
        return true;
    }
    let text = text.trim().to_owned();
    let path = path.to_string_lossy().into_owned();
    // the bound covers the text as formatted, with its path header.
    let formatted = format!("Instructions from {path}:\n{text}\n\n");
    if result.instructions.len() + formatted.len() > MAX_TOTAL {
        return false;
    }
    result.instructions.push_str(&formatted);
    result.instruction_sources.push(Source { path, text });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_total_bound_counts_each_source_as_formatted() {
        let mut result = Discovery {
            instructions: "x".repeat(MAX_TOTAL - 10),
            ..Discovery::default()
        };
        // the text fits; with its header it does not.
        assert!(!append_source(
            &mut result,
            Path::new("/w/AGENTS.md"),
            "short"
        ));
        assert_eq!(result.instructions.len(), MAX_TOTAL - 10);
        assert!(result.instruction_sources.is_empty());
    }
}
