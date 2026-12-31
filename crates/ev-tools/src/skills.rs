//! Skill catalogs contain canonical locations. Resource reads remain confined.
use crate::{Result, ToolError};
use cap_std::fs::OpenOptionsExt;
use ev_protocol::Skill;
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 64 << 10;
const ROOTS: [&str; 8] = [
    ".ev/skills",
    ".agents/skills",
    ".codex/skills",
    ".claude/skills",
    ".opencode/skills",
    ".claw/skills",
    ".fx/skills",
    "skills",
];
#[derive(Default, Debug)]
pub struct Discovery {
    pub catalog: Vec<Skill>,
    pub warnings: Vec<String>,
}

/// The name at the start of the text after a '$', or empty if none.
/// The composer must only suggest names the session will recognize.
pub fn mention_name(text: &str) -> &str {
    if !text
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
    {
        return "";
    }
    let end = text
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        .count();
    &text[..end]
}

pub fn discover(cwd: &Path, home: &Path, config: &Path, managed: bool) -> Discovery {
    let mut found = Discovery::default();
    let cwd = match fs::canonicalize(cwd) {
        Ok(path) => path,
        Err(error) => {
            found.warnings.push(format!(
                "cannot resolve workspace for skill discovery: {error}"
            ));
            return found;
        }
    };
    let home = fs::canonicalize(home).unwrap_or_else(|_| home.into());
    let mut roots = Vec::new();
    if !config.as_os_str().is_empty() {
        roots.push((config.join("skills"), None));
    }
    if managed {
        roots.extend(
            ROOTS
                .iter()
                .map(|relative| (cwd.join(relative), Some(cwd.clone()))),
        );
    } else {
        let mut ancestor = Some(cwd.as_path());
        while let Some(path) = ancestor {
            if path == home {
                break;
            }
            roots.extend(ROOTS.iter().map(|relative| (path.join(relative), None)));
            ancestor = path.parent();
        }
    }
    let mut seen = BTreeSet::new();
    for (root, boundary) in roots {
        let canonical = match fs::canonicalize(root) {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                found.warnings.push(error.to_string());
                continue;
            }
        };
        if boundary
            .as_ref()
            .is_some_and(|boundary| !canonical.starts_with(boundary))
        {
            found
                .warnings
                .push("repository skill escapes the workspace; remove the symlink".into());
            continue;
        }
        walk(
            &canonical,
            &canonical,
            boundary.as_deref(),
            &mut seen,
            &mut found,
        );
    }
    found
        .catalog
        .sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    found
}
fn walk(
    root: &Path,
    path: &Path,
    boundary: Option<&Path>,
    seen: &mut BTreeSet<PathBuf>,
    found: &mut Discovery,
) {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => {
            found.warnings.push(error.to_string());
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                found.warnings.push(error.to_string());
                continue;
            }
        };
        let path = entry.path();
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(error) => {
                found.warnings.push(error.to_string());
                continue;
            }
        };
        if kind.is_dir() {
            let depth = path
                .strip_prefix(root)
                .map_or(0, |relative| relative.components().count());
            if depth < 5 && entry.file_name() != ".git" && entry.file_name() != "node_modules" {
                walk(root, &path, boundary, seen, found);
            }
        } else if let Some(path) = skill_file(entry.file_name() == "SKILL.md", path, kind) {
            let canonical = match fs::canonicalize(&path) {
                Ok(path) => path,
                Err(error) => {
                    found.warnings.push(error.to_string());
                    continue;
                }
            };
            if boundary.is_some_and(|boundary| !canonical.starts_with(boundary)) {
                found.warnings.push(format!(
                    "{}: repository skill escapes the workspace; remove the symlink",
                    path.display()
                ));
                continue;
            }
            if seen.contains(&canonical) {
                continue;
            }
            match metadata(&canonical) {
                Ok(skill) => {
                    seen.insert(canonical);
                    found.catalog.push(skill);
                }
                Err(error) => found.warnings.push(format!("{}: {error}", path.display())),
            }
        }
    }
}
/// The skill at an entry that is no folder: a SKILL.md, or a link to a folder
/// with one, as installers make for each skill from one shared copy. Nothing
/// else behind a link is searched, since it could lead back up or to a disk.
fn skill_file(named: bool, path: PathBuf, kind: fs::FileType) -> Option<PathBuf> {
    if named {
        return Some(path);
    }
    let inside = path.join("SKILL.md");
    (kind.is_symlink() && inside.is_file()).then_some(inside)
}
#[derive(Default, Deserialize)]
struct Header {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
}
fn metadata(path: &Path) -> Result<Skill> {
    let mut skill = Skill {
        name: path
            .parent()
            .and_then(Path::file_name)
            .map_or(String::new(), |name| name.to_string_lossy().into()),
        description: String::new(),
        path: path.to_string_lossy().into(),
    };
    let text = read(std::slice::from_ref(&skill), &skill.path, "")?;
    if let Some(header) = front_matter(&text)? {
        let header: Header = serde_yaml::from_str(&header)
            .or_else(|error| plain_header(&header).ok_or(error))
            .map_err(|e| ToolError(format!("invalid skill front matter: {e}")))?;
        if !header.name.is_empty() {
            skill.name = header.name;
        }
        skill.description = header.description.trim().into();
    }
    Ok(skill)
}

/// The name and description of a header that is not valid YAML. Authors write
/// both as plain text, so a description may hold ": ", which YAML reads as
/// another field, and a field ev does not use may hold a list such as
/// `argument-hint: [file] [mode]`. Each field is read by itself, and as text
/// where YAML refuses it.
fn plain_header(header: &str) -> Option<Header> {
    let mut found = Header::default();
    let mut lines = header.lines().peekable();
    while let Some(line) = lines.next() {
        let mut field = line.to_owned();
        while let Some(more) =
            lines.next_if(|line| line.is_empty() || line.starts_with([' ', '\t']))
        {
            field.push('\n');
            field.push_str(more);
        }
        let Some((key, text)) = field.split_once(':') else {
            continue;
        };
        let slot = match key {
            "name" => &mut found.name,
            "description" => &mut found.description,
            _ => continue,
        };
        // the first of two wins.
        if slot.is_empty() {
            *slot = serde_yaml::from_str(text)
                .unwrap_or_else(|_| text.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    }
    (!found.description.is_empty()).then_some(found)
}

/// Find the YAML header without normalizing or copying the document body.
fn front_matter(text: &str) -> Result<Option<Cow<'_, str>>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(front) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return Ok(None);
    };
    let mut size = 0;
    let mut crlf = false;
    for raw in front.split_inclusive('\n') {
        if header_line(raw) == "---" {
            let raw_header = &front[..size];
            if !crlf {
                return Ok(Some(Cow::Borrowed(
                    raw_header.strip_suffix('\n').unwrap_or(raw_header),
                )));
            }
            let mut header = String::with_capacity(size);
            for raw in raw_header.split_inclusive('\n') {
                header.push_str(header_line(raw));
                header.push('\n');
            }
            header.pop();
            return Ok(Some(Cow::Owned(header)));
        }
        size += raw.len();
        crlf |= raw.ends_with("\r\n");
    }
    Err(ToolError(
        "unterminated YAML header; add a closing --- line".into(),
    ))
}

/// Preserve the former CRLF normalization followed by `str::lines`.
fn header_line(raw: &str) -> &str {
    raw.strip_suffix("\r\r\n")
        .or_else(|| raw.strip_suffix("\r\n"))
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw)
}

pub fn read(catalog: &[Skill], location: &str, resource: &str) -> Result<String> {
    let skill = catalog
        .iter()
        .find(|skill| skill.path == location)
        .ok_or_else(|| {
            ToolError(
                "skill location is not in the catalog; copy an advertised path exactly".into(),
            )
        })?;
    let path = Path::new(&skill.path);
    let root = path
        .parent()
        .ok_or_else(|| ToolError("skill path has no parent".into()))?;
    let directory = cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
    let resource = if resource.is_empty() {
        path.file_name()
            .ok_or_else(|| ToolError("skill path has no filename".into()))?
            .to_str()
            .ok_or_else(|| ToolError("skill path is not UTF-8".into()))?
    } else {
        resource
    };
    let mut options = cap_std::fs::OpenOptions::new();
    options.read(true).custom_flags(nix::libc::O_NONBLOCK);
    let file = directory.open_with(resource, &options)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(ToolError(
            "skill file must be regular and at most 65536 bytes; split it into resources".into(),
        ));
    }
    let mut data = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut data)?;
    if data.len() > 64 << 10 {
        return Err(ToolError(
            "skill file is too large; split it into resources".into(),
        ));
    }
    String::from_utf8(data)
        .map_err(|_| ToolError("skill file is not UTF-8; use a smaller UTF-8 file".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    #[test]
    fn managed_catalog_rejects_repo_symlink_escape_and_ignores_ancestors() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().join("workspace");
        let global = directory.path().join("global");
        fs::create_dir_all(workspace.join("skills/local")).unwrap();
        fs::create_dir_all(global.join("skills/shared")).unwrap();
        fs::create_dir_all(directory.path().join(".agents/skills/ancestor")).unwrap();
        fs::write(
            workspace.join("skills/local/SKILL.md"),
            "---\nname: local\ndescription: >\n  bounded\n  metadata\n---\ninstructions",
        )
        .unwrap();
        fs::write(global.join("skills/shared/SKILL.md"), "global").unwrap();
        fs::write(
            directory.path().join(".agents/skills/ancestor/SKILL.md"),
            "ancestor",
        )
        .unwrap();
        fs::create_dir_all(workspace.join(".agents")).unwrap();
        symlink(global.join("skills"), workspace.join(".agents/skills")).unwrap();
        let found = discover(&workspace, directory.path(), &global, true);
        assert_eq!(found.catalog.len(), 2);
        assert_eq!(found.catalog[0].name, "local");
        assert_eq!(found.catalog[0].description, "bounded metadata");
        assert!(
            found
                .warnings
                .iter()
                .any(|warning| warning.contains("escapes"))
        );
        let ordinary = discover(&workspace, Path::new("/nonexistent-home"), &global, false);
        assert!(
            ordinary
                .catalog
                .iter()
                .any(|skill| skill.name == "ancestor")
        );
    }
    #[test]
    fn a_linked_skill_folder_is_found_once_and_kept_in_a_managed_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().join("workspace");
        let shared = workspace.join(".agents/skills/shared");
        let outside = directory.path().join("dotfiles/outside");
        let linked = workspace.join(".claude/skills");
        for path in [&shared, &outside, &linked] {
            fs::create_dir_all(path).unwrap();
        }
        fs::write(shared.join("SKILL.md"), "shared").unwrap();
        fs::write(shared.join("notes.md"), "notes").unwrap();
        fs::write(outside.join("SKILL.md"), "outside").unwrap();
        symlink("../../.agents/skills/shared", linked.join("shared")).unwrap();
        symlink(&outside, linked.join("outside")).unwrap();
        // neither a loop nor a link to something else is a skill.
        symlink("..", linked.join("loop")).unwrap();
        symlink("missing", linked.join("dangling")).unwrap();
        let home = Path::new("/nonexistent-home");
        let names = |found: &Discovery| -> Vec<_> {
            let names = found.catalog.iter().map(|skill| skill.name.clone());
            names.collect()
        };
        let found = discover(&workspace, home, Path::new(""), false);
        assert_eq!(names(&found), ["outside", "shared"]);
        assert_eq!(found.warnings, [] as [String; 0]);
        let shared = &found.catalog[1].path;
        assert_eq!(read(&found.catalog, shared, "notes.md").unwrap(), "notes");
        let managed = discover(&workspace, home, Path::new(""), true);
        assert_eq!(names(&managed), ["shared"]);
        assert!(managed.warnings[0].contains("outside/SKILL.md: repository skill escapes"));
    }
    #[test]
    fn catalog_read_confines_resources_and_rejects_fifo_and_large_files() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("skill");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("SKILL.md"), "main").unwrap();
        fs::write(root.join("resource"), "resource").unwrap();
        fs::write(directory.path().join("secret"), "do not read").unwrap();
        symlink("../secret", root.join("escape")).unwrap();
        symlink("resource", root.join("local-link")).unwrap();
        let catalog = vec![metadata(&root.join("SKILL.md")).unwrap()];
        let location = &catalog[0].path;
        assert_eq!(read(&catalog, location, "").unwrap(), "main");
        assert_eq!(read(&catalog, location, "local-link").unwrap(), "resource");
        assert!(read(&catalog, location, "../secret").is_err());
        assert!(read(&catalog, location, "escape").is_err());
        assert!(read(&catalog, "not-advertised", "").is_err());
        fs::write(root.join("large"), vec![b'x'; 65537]).unwrap();
        assert!(read(&catalog, location, "large").is_err());
        nix::unistd::mkfifo(
            &root.join("fifo"),
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .unwrap();
        assert!(read(&catalog, location, "fifo").is_err());
        // A valid header does not exempt the body from whole-file validation.
        fs::write(root.join("SKILL.md"), b"---\nname: a\n---\n\xff").unwrap();
        assert!(metadata(&root.join("SKILL.md")).is_err());
    }

    #[test]
    fn header_only_normalization_preserves_boundaries_and_scalar_text() {
        assert!(matches!(
            front_matter("---\nname: a\n---\nbody\r\n").unwrap(),
            Some(Cow::Borrowed("name: a"))
        ));
        assert!(
            matches!(front_matter("---\r\nname: a\r\n---\r\nbody").unwrap(), Some(Cow::Owned(ref header)) if header == "name: a")
        );
        for text in [
            "",
            "plain\r\nbody",
            "\u{feff}---\r\nname: a\ndescription: |+\r\n  first\n  second\r\n---\r\nbody",
            "---\n\nname: a\r\r\n---",
            "---\n---\r\r\nbody",
            "---\r\nname: a\n---\r",
            "---\r\r\nname: a\n---",
            "---\nname: a\n----\n--- trailing\n---\nbody",
            "---\nname: a\n--- trailing",
        ] {
            let normalized = text.replace("\r\n", "\n");
            let original = normalized.strip_prefix('\u{feff}').unwrap_or(&normalized);
            let expected = original.strip_prefix("---\n").map(|front| {
                let end = front.lines().position(|line| line == "---");
                end.map(|end| front.lines().take(end).collect::<Vec<_>>().join("\n"))
            });
            match expected {
                Some(Some(header)) => assert_eq!(
                    front_matter(text).unwrap().as_deref(),
                    Some(header.as_str())
                ),
                Some(None) => assert!(front_matter(text).is_err()),
                None => assert_eq!(front_matter(text).unwrap(), None),
            }
        }
    }

    #[test]
    fn a_header_that_is_not_yaml_still_gives_its_name_and_description() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("SKILL.md");
        let described = |header: &str| {
            fs::write(&path, format!("---\n{header}\n---\nbody")).unwrap();
            metadata(&path).map(|skill| (skill.name, skill.description))
        };
        for (header, description) in [
            (
                "name: a\ndescription: Use when: a \"chart\" is asked for",
                "Use when: a \"chart\" is asked for",
            ),
            (
                "name: a\ndescription: [beta] Fills forms",
                "[beta] Fills forms",
            ),
            (
                "name: a\ndescription: Fixes issues\nargument-hint: [issue] [mode]",
                "Fixes issues",
            ),
            (
                "name: a\ndescription: >\n  Two\n  lines: here\nargument-hint: [a] [b]",
                "Two lines: here",
            ),
            (
                "description: 'It''s: quoted'\nname: \"a\"\nhint: *x y",
                "It's: quoted",
            ),
            (
                "name: a\ndescription: Use when: it\n  runs on",
                "Use when: it runs on",
            ),
        ] {
            assert_eq!(
                described(header).unwrap(),
                ("a".into(), description.into()),
                "{header}"
            );
        }
        // with no description to show, the error says what to fix.
        let refused = described("name: a: b").unwrap_err().to_string();
        assert!(refused.contains("mapping values"), "{refused}");
    }
    #[test]
    fn a_header_accepts_lf_and_crlf_with_or_without_a_bom() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("SKILL.md");
        for ending in ["\n", "\r\n"] {
            let header = ["---", "name: a", "description: b", "---", "body"].join(ending);
            for prefix in ["", "\u{feff}"] {
                let text = format!("{prefix}{header}");
                fs::write(&path, &text).unwrap();
                let skill = metadata(&path).unwrap();
                assert_eq!((&*skill.name, &*skill.description), ("a", "b"), "{text:?}");
            }
        }
    }
}
