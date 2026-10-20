//! The recorded skill catalog, split into the project's skills and the
//! rest, for the inspector and the text dump. The server discovered it
//! when the session started; nothing here reads the disk.

use std::path::{Component, Path, PathBuf};

use ev_protocol::Skill;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Project,
    Global,
}

impl Group {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Project => "Project",
            Self::Global => "Global",
        }
    }
}

pub(crate) struct Entry<'a> {
    pub(crate) skill: &'a Skill,
    /// Relative to the project for project skills, else as recorded.
    pub(crate) path: String,
}

fn normalized(path: &str) -> PathBuf {
    let mut result = PathBuf::new();
    normalize_into(path, &mut result);
    result
}

/// [`normalized`] into `out`, whose buffer it reuses.
fn normalize_into(path: &str, out: &mut PathBuf) {
    out.as_mut_os_string().clear();
    for part in Path::new(path).components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            _ => out.push(part),
        }
    }
}

/// Project skills sit under `root`, compared by whole components; the
/// rest are global. Both keep the server's order. The server records
/// resolved skill paths, so a root under macOS's /tmp or /var also
/// matches under /private, where those links lead.
pub(crate) fn groups<'a>(root: &str, skills: &'a [Skill]) -> [(Group, Vec<Entry<'a>>); 2] {
    let mut project = Vec::new();
    let mut global = Vec::new();
    classify(root, skills, |skill, relative| match relative {
        Some(relative) => project.push(Entry {
            skill,
            path: relative.to_string_lossy().into_owned(),
        }),
        None => global.push(Entry {
            skill,
            path: skill.path.clone(),
        }),
    });
    [(Group::Project, project), (Group::Global, global)]
}

/// [`groups`] without the paths, for a view that shows only the skills.
pub(crate) fn split<'a>(root: &str, skills: &'a [Skill]) -> [(Group, Vec<&'a Skill>); 2] {
    let mut project = Vec::new();
    let mut global = Vec::new();
    classify(root, skills, |skill, relative| match relative {
        Some(_) => project.push(skill),
        None => global.push(skill),
    });
    [(Group::Project, project), (Group::Global, global)]
}

/// Calls `each` with every skill and its path relative to `root`, or
/// `None` for a global skill.
fn classify<'a>(root: &str, skills: &'a [Skill], mut each: impl FnMut(&'a Skill, Option<&Path>)) {
    let absolute = Path::new(root).is_absolute();
    let root = normalized(root);
    let private = Path::new("/private").join(root.strip_prefix("/").unwrap_or(&root));
    let mut path = PathBuf::new();
    for skill in skills {
        normalize_into(&skill.path, &mut path);
        let relative = path
            .strip_prefix(&root)
            .or_else(|_| path.strip_prefix(&private))
            .ok()
            .filter(|_| absolute && Path::new(&skill.path).is_absolute());
        each(skill, relative);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouping_is_component_safe_and_preserves_duplicates_and_order() {
        let skills: Vec<Skill> = [
            "/work/a",
            "/work-other/a",
            "/work/../outside/a",
            "/work/nested/../b",
            "relative",
            "/work/a",
        ]
        .into_iter()
        .map(|path| Skill {
            name: "same".into(),
            path: path.into(),
            ..Default::default()
        })
        .collect();
        let [(group, project), (_, global)] = groups("/work", &skills);
        assert_eq!(group, Group::Project);
        assert_eq!(
            project.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
            ["a", "b", "a"]
        );
        assert_eq!(
            global.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
            ["/work-other/a", "/work/../outside/a", "relative"]
        );
        assert!(groups("", &skills)[0].1.is_empty());
        let resolved = [Skill {
            path: "/private/tmp/repo/.claude/skills/q/SKILL.md".into(),
            ..Default::default()
        }];
        let [(_, project), _] = groups("/tmp/repo", &resolved);
        assert_eq!(project[0].path, ".claude/skills/q/SKILL.md");
    }
}
