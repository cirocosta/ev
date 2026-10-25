//! Organizational projects are separate from configured Git resources.
use crate::{Client, Error, HEAD_TIMEOUT, answer, decode, encode, escape, http};
pub use ev_protocol::WorkProject;
use serde::{Deserialize, Serialize};

impl Client {
    pub fn work_projects(&self) -> Result<Vec<WorkProject>, Error> {
        self.require_project_catalog()?;
        self.get_json("/v1/project-catalog")
    }
    /// A new entry uses `previous: None`. Edits compare the full previous entry.
    /// Generate a stable id once with `new_input_id` and retain it across retries.
    pub fn put_work_project(
        &self,
        definition: &WorkProject,
        previous: Option<&WorkProject>,
    ) -> Result<WorkProject, Error> {
        #[derive(Serialize)]
        struct Put<'a> {
            definition: &'a WorkProject,
            previous: Option<&'a WorkProject>,
        }
        let path = format!("/v1/project-catalog/{}", escape(&definition.id));
        decode(
            &path,
            &self.work_project_mutation(
                "PUT",
                &path,
                &Put {
                    definition,
                    previous,
                },
            )?,
        )
    }
    /// Removes only the catalog entry, never session history or execution files.
    pub fn remove_work_project(&self, previous: &WorkProject) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Delete<'a> {
            previous: &'a WorkProject,
        }
        #[derive(Deserialize)]
        struct Removed {
            removed: bool,
        }
        let path = format!("/v1/project-catalog/{}", escape(&previous.id));
        let result: Removed = decode(
            &path,
            &self.work_project_mutation("DELETE", &path, &Delete { previous })?,
        )?;
        if !result.removed {
            return Err(Error::Decode(
                "server did not confirm project removal".into(),
            ));
        }
        Ok(())
    }
    pub(crate) fn require_project_catalog(&self) -> Result<(), Error> {
        if !self
            .info()?
            .capabilities
            .iter()
            .any(|c| c == "project-catalog")
        {
            return Err(Error::Invalid(
                "Upgrade the executing server for organizational projects.".into(),
            ));
        }
        Ok(())
    }
    fn work_project_mutation(
        &self,
        method: &str,
        path: &str,
        body: &impl Serialize,
    ) -> Result<Vec<u8>, Error> {
        self.require_project_catalog()?;
        let bytes = encode(body)?;
        answer(
            http::request(
                &self.endpoint,
                method,
                path,
                &self.id,
                Some(http::Body {
                    content_type: "application/json",
                    source: http::Source::Bytes(&bytes),
                    progress: &mut |_| {},
                }),
                (HEAD_TIMEOUT, HEAD_TIMEOUT),
            )?,
            path,
        )
    }
}
