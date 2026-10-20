//! Lexical grouping of recorded skill metadata, shared by the card and dump.

use std::path::{Component, Path, PathBuf};

use ev_protocol::Skill;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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

pub(crate) struct CatalogEntry<'a> {
    pub(crate) skill: &'a Skill,
    pub(crate) path: String,
}

fn normalized(path: &str) -> PathBuf {
    let mut result = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            _ => result.push(part),
        }
    }
    result
}

pub(crate) fn groups(setup: &ev_protocol::Setup) -> [(Group, Vec<CatalogEntry<'_>>); 2] {
    let root = normalized(&setup.path);
    let mut project = Vec::new();
    let mut global = Vec::new();
    for skill in &setup.skills {
        let path = normalized(&skill.path);
        let relative = path.strip_prefix(&root).ok().filter(|_| {
            Path::new(&setup.path).is_absolute() && Path::new(&skill.path).is_absolute()
        });
        if let Some(relative) = relative {
            project.push(CatalogEntry {
                skill,
                path: relative.to_string_lossy().into_owned(),
            });
        } else {
            global.push(CatalogEntry {
                skill,
                path: skill.path.clone(),
            });
        }
    }
    [(Group::Project, project), (Group::Global, global)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouping_is_component_safe_and_preserves_duplicates_and_order() {
        let mut setup = ev_protocol::Setup {
            start: chrono::Utc::now().fixed_offset(),
            end: None,
            repository: String::new(),
            base_ref: String::new(),
            path: "/work".into(),
            branch: String::new(),
            commit: String::new(),
            skills: Vec::new(),
            failed: false,
            error: None,
        };
        setup.skills = [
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
        let [(group, project), (_, global)] = groups(&setup);
        assert_eq!(group, Group::Project);
        assert_eq!(
            project.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
            ["a", "b", "a"]
        );
        assert_eq!(
            global.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
            ["/work-other/a", "/work/../outside/a", "relative"]
        );
        setup.path.clear();
        assert!(groups(&setup)[0].1.is_empty());
    }
}
