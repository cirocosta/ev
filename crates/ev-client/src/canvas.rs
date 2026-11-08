//! Session-owned canvas revisions and proposal decisions.
use crate::{Client, Error, HEAD_TIMEOUT, answer_status_with_limit, decode, escape, http};
use ev_protocol::{CanvasDecision, CanvasProposal, CanvasSave, CanvasScene, CanvasState};

impl Client {
    /// Reads all retained revisions and proposals for a session.
    pub fn canvas_state(&self, session: &str) -> Result<CanvasState, Error> {
        let path = format!("/v1/sessions/{}/canvases", escape(session));
        let response = http::get(&self.endpoint, &path, &self.id, HEAD_TIMEOUT, HEAD_TIMEOUT)?;
        // The retained data budget excludes the JSON envelope and array separators.
        decode(
            &path,
            &answer_status_with_limit(response, &path, 200, 17 << 20)?,
        )
    }

    /// Saves a revision using the request's stable operation identity.
    pub fn canvas_save(&self, session: &str, request: &CanvasSave) -> Result<CanvasScene, Error> {
        self.send(
            &format!("/v1/sessions/{}/canvases/revisions", escape(session)),
            request,
        )
    }

    /// Records a proposal decision using the request's stable operation identity.
    pub fn canvas_decide(
        &self,
        session: &str,
        request: &CanvasDecision,
    ) -> Result<CanvasProposal, Error> {
        self.send(
            &format!(
                "/v1/sessions/{}/canvas-proposals/decisions",
                escape(session)
            ),
            request,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn scene() -> Value {
        json!({"schema":1,"id":"scene","name":"drawing","width":10,"height":10,
            "revision":1,"marks":[],"preview":{"ref":"abc","name":"","mime":"image/png","size":0,"width":0,"height":0}})
    }

    fn exchange(
        expected: &'static str,
        sent: Option<Value>,
        status: &'static str,
        response: Value,
        run: impl FnOnce(&Client),
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::from_url(
            &format!("http://{}", listener.local_addr().unwrap()),
            "viewer",
        )
        .unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut header = Vec::new();
            let mut byte = [0];
            while !header.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
            }
            let head = String::from_utf8(header).unwrap();
            assert!(head.starts_with(expected), "{head}");
            assert!(
                head.to_ascii_lowercase()
                    .contains("x-ev-client: viewer\r\n")
            );
            if let Some(sent) = sent {
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap();
                let mut body = vec![0; length];
                socket.read_exact(&mut body).unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), sent);
            }
            let body = serde_json::to_vec(&response).unwrap();
            write!(
                socket,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            socket.write_all(&body).unwrap();
        });
        run(&client);
        server.join().unwrap();
    }

    #[test]
    fn canvas_state_response_has_bounded_envelope_headroom() {
        fn response(size: usize) -> http::Response {
            http::Response {
                status: 200,
                etag: None,
                body: Box::new(std::io::Cursor::new(vec![b' '; size])),
            }
        }
        assert!(
            answer_status_with_limit(response((16 << 20) + 1), "canvas", 200, 17 << 20).is_ok()
        );
        assert!(matches!(
            answer_status_with_limit(response((17 << 20) + 1), "canvas", 200, 17 << 20),
            Err(Error::Decode(_))
        ));
    }

    #[test]
    fn state_reads_history_and_proposals() {
        let proposal = json!({"request":"r","scene":"scene","revision":1,"selected":["m"],"additions":[],"reason":"why","decision":null});
        let body = json!({"scenes":[scene(),scene()],"proposals":[proposal],"requests":[],"saves":[],"decisions":[],"retained_bytes":0});
        exchange(
            "GET /v1/sessions/id/canvases ",
            None,
            "200 OK",
            body.clone(),
            |client| {
                assert_eq!(
                    serde_json::to_value(client.canvas_state("id").unwrap()).unwrap(),
                    body
                );
            },
        );
    }

    #[test]
    fn save_posts_the_request_and_decodes_the_scene() {
        let body = json!({"operation":"op","expected_revision":0,"scene":scene()});
        let request = serde_json::from_value(body.clone()).unwrap();
        exchange(
            "POST /v1/sessions/id/canvases/revisions ",
            Some(body),
            "200 OK",
            scene(),
            |client| {
                assert_eq!(
                    serde_json::to_value(client.canvas_save("id", &request).unwrap()).unwrap(),
                    scene()
                );
            },
        );
    }

    #[test]
    fn decide_posts_the_request_and_decodes_the_proposal() {
        let body = json!({"operation":"op","proposal":"r","expected_revision":1,"decision":"reject","preview":null});
        let request = serde_json::from_value(body.clone()).unwrap();
        let response = json!({"request":"r","scene":"scene","revision":1,"selected":["m"],"additions":[],"reason":"why","decision":"reject"});
        exchange(
            "POST /v1/sessions/id/canvas-proposals/decisions ",
            Some(body),
            "200 OK",
            response.clone(),
            |client| {
                assert_eq!(
                    serde_json::to_value(client.canvas_decide("id", &request).unwrap()).unwrap(),
                    response
                );
            },
        );
    }

    #[test]
    fn refusal_is_returned_without_retrying_the_mutation() {
        let body = json!({"operation":"op","proposal":"r","expected_revision":1,"decision":"reject","preview":null});
        let request = serde_json::from_value(body.clone()).unwrap();
        exchange(
            "POST /v1/sessions/id/canvas-proposals/decisions ",
            Some(body),
            "409 Conflict",
            json!({"error":"stale","code":"conflict"}),
            |client| {
                assert!(matches!(
                    client.canvas_decide("id", &request),
                    Err(Error::Refused { status: 409, .. })
                ));
            },
        );
    }
}
