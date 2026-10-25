//! Compare-and-swap edits of the executing server's project catalog.
use serde::{Deserialize, Serialize};

use crate::{Client, ConfiguredProject, Error, HEAD_TIMEOUT, answer, decode, encode, escape, http};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDefinition {
    pub repository: String,
    pub base_branch: String,
}

impl From<&ConfiguredProject> for ProjectDefinition {
    fn from(project: &ConfiguredProject) -> Self {
        Self {
            repository: project.repository.clone(),
            base_branch: project.base_branch.clone(),
        }
    }
}

impl Client {
    /// Creates with `previous: None`, or replaces exactly the definition read.
    pub fn put_project(
        &self,
        alias: &str,
        definition: &ProjectDefinition,
        previous: Option<&ProjectDefinition>,
    ) -> Result<ConfiguredProject, Error> {
        #[derive(Serialize)]
        struct Put<'a> {
            definition: &'a ProjectDefinition,
            previous: Option<&'a ProjectDefinition>,
        }
        let path = format!("/v1/projects/{}", escape(alias));
        decode(
            &path,
            &self.catalog_mutation(
                "PUT",
                &path,
                &Put {
                    definition,
                    previous,
                },
            )?,
        )
    }

    /// Removes exactly the definition read. Sessions and files stay in place.
    pub fn remove_project(&self, alias: &str, previous: &ProjectDefinition) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Delete<'a> {
            previous: &'a ProjectDefinition,
        }
        #[derive(Deserialize)]
        struct Removed {
            removed: bool,
        }
        let path = format!("/v1/projects/{}", escape(alias));
        let result: Removed = decode(
            &path,
            &self.catalog_mutation("DELETE", &path, &Delete { previous })?,
        )?;
        if !result.removed {
            return Err(Error::Decode(
                "server did not confirm project removal".into(),
            ));
        }
        Ok(())
    }

    fn catalog_mutation(
        &self,
        method: &str,
        path: &str,
        body: &impl Serialize,
    ) -> Result<Vec<u8>, Error> {
        if !self
            .info()?
            .capabilities
            .iter()
            .any(|c| c == "project-management")
        {
            return Err(Error::Invalid(
                "Update ev on the executing machine to manage projects.".into(),
            ));
        }
        let bytes = encode(body)?;
        let response = http::request(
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
        )?;
        match answer(response, path) {
            Err(Error::Refused { status: 404 | 405, .. }) => Err(Error::Invalid("Project management is unavailable. Update ev on the executing machine and reload projects.".into())),
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    fn server(
        responses: Vec<&'static str>,
    ) -> (
        Client,
        std::thread::JoinHandle<Vec<(String, serde_json::Value)>>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            crate::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let task = std::thread::spawn(move || {
            responses
                .into_iter()
                .map(|response| {
                    let (mut socket, _) = listener.accept().unwrap();
                    socket
                        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    let mut reader = BufReader::new(socket.try_clone().unwrap());
                    let mut request = String::new();
                    reader.read_line(&mut request).unwrap();
                    let mut length = 0;
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        if line == "\r\n" {
                            break;
                        }
                        if let Some(value) =
                            line.to_ascii_lowercase().strip_prefix("content-length:")
                        {
                            length = value.trim().parse::<usize>().unwrap();
                        }
                    }
                    let mut bytes = vec![0; length];
                    reader.read_exact(&mut bytes).unwrap();
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                        response.len()
                    )
                    .unwrap();
                    (request, serde_json::from_slice(&bytes).unwrap_or_default())
                })
                .collect()
        });
        (client, task)
    }

    const INFO: &str = r#"{"api":6,"capabilities":["project-management"]}"#;
    const PROJECT: &str = r#"{"alias":"a/b ?","repository":"/repo","base_branch":"main","repository_key":"repo","endpoint_hash":"hash"}"#;

    #[test]
    fn cas_wire_contract_escapes_alias_and_preserves_previous() {
        let (client, task) = server(vec![
            INFO,
            PROJECT,
            INFO,
            PROJECT,
            INFO,
            r#"{"removed":true}"#,
        ]);
        let definition = ProjectDefinition {
            repository: "/repo".into(),
            base_branch: "main".into(),
        };
        client.put_project("a/b ?", &definition, None).unwrap();
        client
            .put_project("a/b ?", &definition, Some(&definition))
            .unwrap();
        client.remove_project("a/b ?", &definition).unwrap();
        let requests = task.join().unwrap();
        assert_eq!(requests[1].0, "PUT /v1/projects/a%2Fb%20%3F HTTP/1.1\r\n");
        assert_eq!(
            requests[1].1,
            serde_json::json!({"definition":definition,"previous":null})
        );
        assert_eq!(
            requests[3].1,
            serde_json::json!({"definition":definition,"previous":definition})
        );
        assert_eq!(
            requests[5].0,
            "DELETE /v1/projects/a%2Fb%20%3F HTTP/1.1\r\n"
        );
        assert_eq!(requests[5].1, serde_json::json!({"previous":definition}));
    }

    #[test]
    fn unsupported_capability_never_mutates() {
        let (client, task) = server(vec![r#"{"api":4}"#]);
        let definition = ProjectDefinition {
            repository: "/repo".into(),
            base_branch: "main".into(),
        };
        assert!(
            client
                .put_project("a", &definition, None)
                .unwrap_err()
                .to_string()
                .contains("Update ev")
        );
        assert_eq!(task.join().unwrap().len(), 1);
    }
}
