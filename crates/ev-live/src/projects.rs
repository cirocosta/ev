//! The project catalog the servers keep, as one shared snapshot.
//!
//! Contract: [`Hub::refresh_projects`](crate::Hub::refresh_projects) asks a
//! machine's server for its catalog and folds the answer into
//! [`Projects`], which [`Hub::projects`](crate::Hub::projects) publishes.
//! The snapshot holds the projects of every machine that answered, merged
//! by id (a project is the same on every machine that lists it; the first
//! machine by name wins), archived ones left out: the project menu and the
//! search list the live projects. A machine that fails keeps the catalog
//! it last answered with, and the snapshot records the failure beside it
//! (the machine and why) until the machine answers again: a failure is
//! published like an answer, so a reader waiting on the ask hears that it
//! ended. Nothing is asked until a reader refreshes, so a hub nobody asks
//! costs nothing.

use std::sync::Arc;

use ev_protocol::WorkProject;

/// A live project: its id and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: Arc<str>,
    pub name: Arc<str>,
}

/// The live projects of the machines that answered, sorted by name
/// (then id), and the same as `(id, name)` sorted by id for lookups.
#[derive(Debug, Clone, Default)]
pub struct Projects {
    by_name: Arc<[Project]>,
    by_id: Arc<[(Arc<str>, Arc<str>)]>,
    failed: Arc<[(Arc<str>, Arc<str>)]>,
}

impl Projects {
    /// The projects, by name.
    pub fn list(&self) -> &[Project] {
        &self.by_name
    }

    /// The `(id, name)` pairs sorted by id, shared: what the sidebar's
    /// filter takes to match a project's name.
    pub fn names(&self) -> Arc<[(Arc<str>, Arc<str>)]> {
        Arc::clone(&self.by_id)
    }

    /// The name of project `id`, by bisection.
    pub fn name_of(&self, id: &str) -> Option<&str> {
        let at = self.by_id.binary_search_by(|(k, _)| (**k).cmp(id)).ok()?;
        Some(&self.by_id[at].1)
    }

    /// The machines whose last ask failed, by name, each with why.
    pub fn failed(&self) -> &[(Arc<str>, Arc<str>)] {
        &self.failed
    }

    /// Whether there is no project.
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    /// The snapshot of `catalogs`, each a machine's name and its projects,
    /// in the order of the machines' names, and of the machines whose last
    /// ask `failed`, each with why.
    pub(crate) fn merge(
        catalogs: &[(Arc<str>, Vec<WorkProject>)],
        failed: &[(Arc<str>, Arc<str>)],
    ) -> Self {
        let mut ordered: Vec<&(Arc<str>, Vec<WorkProject>)> = catalogs.iter().collect();
        ordered.sort_by(|a, b| a.0.cmp(&b.0));
        let mut by_id: Vec<(Arc<str>, Arc<str>)> = Vec::new();
        for (_, projects) in ordered {
            for project in projects.iter().filter(|p| !p.archived && !p.id.is_empty()) {
                if !by_id.iter().any(|(id, _)| **id == *project.id) {
                    by_id.push((project.id.as_str().into(), project.name.as_str().into()));
                }
            }
        }
        let mut by_name: Vec<Project> = by_id
            .iter()
            .map(|(id, name)| Project {
                id: Arc::clone(id),
                name: Arc::clone(name),
            })
            .collect();
        by_name.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        by_id.sort();
        let mut failed = failed.to_vec();
        failed.sort();
        Self {
            by_name: by_name.into(),
            by_id: by_id.into(),
            failed: failed.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str, name: &str, archived: bool) -> WorkProject {
        WorkProject {
            archived,
            id: id.into(),
            name: name.into(),
            description: None,
        }
    }

    #[test]
    fn projects_merge_by_id_without_archived_ones_and_sort_by_name() {
        let one = (
            Arc::<str>::from("one"),
            vec![project("p2", "billing", false), project("p9", "Old", true)],
        );
        let two = (
            Arc::<str>::from("two"),
            vec![
                project("p2", "Billing again", false),
                project("p1", "Atlas", false),
            ],
        );
        // the order of the machines in the list does not matter
        let merged = Projects::merge(&[two, one], &[]);
        let shown: Vec<_> = merged.list().iter().map(|p| (&*p.id, &*p.name)).collect();
        assert_eq!(shown, [("p1", "Atlas"), ("p2", "billing")]);
        assert_eq!(merged.name_of("p2"), Some("billing"));
        assert_eq!(merged.name_of("p9"), None, "archived");
        assert_eq!(merged.name_of("zz"), None);
        assert_eq!(&*merged.names()[0].0, "p1");
    }
}
