//! Organizational projects group sessions independently of working-copy inputs.
use crate::{Client, Error, decode, escape};
pub use ev_protocol::WorkProject;
use serde::{Deserialize, Serialize};

impl Client {
    pub fn work_projects(&self) -> Result<Vec<WorkProject>, Error> {
        self.get_json("/v1/projects")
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
        let path = format!("/v1/projects/{}", escape(&definition.id));
        decode(
            &path,
            &self.exchange(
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
        let path = format!("/v1/projects/{}", escape(&previous.id));
        let result: Removed = decode(
            &path,
            &self.exchange("DELETE", &path, &Delete { previous })?,
        )?;
        if !result.removed {
            return Err(Error::Decode(
                "server did not confirm project removal".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod async_tests {
    use crate::scripted::{ok, refused, serve};

    #[tokio::test]
    async fn the_async_catalog_asks_the_same_route_and_reads_the_same_entries() {
        let body = r#"[{"id":"p1","name":"Billing"},{"id":"p2","name":"Old","archived":true,"description":"gone"}]"#;
        let (transport, mut seen, server) = serve(vec![
            ok(body),
            refused(
                "404 Not Found",
                r#"{"code":"not_found","error":"no projects"}"#,
            ),
        ])
        .await;
        let projects = transport.work_projects().await.unwrap();
        assert!(
            seen.recv()
                .await
                .unwrap()
                .head
                .starts_with("GET /v1/projects HTTP/1.1")
        );
        assert_eq!(projects.len(), 2);
        assert_eq!(
            (projects[0].id.as_str(), projects[0].name.as_str()),
            ("p1", "Billing")
        );
        assert!(!projects[0].archived && projects[1].archived);
        assert_eq!(projects[1].description.as_deref(), Some("gone"));
        let error = transport.work_projects().await.unwrap_err();
        assert_eq!(error.code(), Some("not_found"));
        server.await.unwrap();
    }
}
