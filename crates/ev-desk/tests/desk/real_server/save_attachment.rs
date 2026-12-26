//! Uploaded chat images become ordinary workspace images in an open preview.

use super::{Scratch, Server, config_for, machine, session_id};
use crate::common::{self, Rig};
use crate::md_preview::{painted, wait_for_draw};
use ev_client::{Client, Create, Endpoint};
use ev_desk::app::{Desk, Setup};
use ev_draw::image::ImageKey;
use ev_draw::render::Drawn;
use ev_host::TextEvent;
use ev_live::{ClientSource, Firehose, SessionKey, Status};
use ev_protocol::Input;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;
use tokio::time::timeout;

const VIEWER: &str = "save-chat-screenshots";
const DOCUMENT: &str = "docs/help/readme.md";
const INITIAL: &str = "# Screenshots\n";
const PROMPT: &str = "Save the two attached screenshots.";
const NAMES: [&str; 2] = ["first.jpg", "second.png"];
const DESTINATIONS: [&str; 2] = ["docs/images/a.jpg", "docs/images/b.png"];
const SAVED: [&str; 2] = ["docs/images/a.png", "docs/images/b.png"];
const SIZES: [(u16, u16); 2] = [(60, 30), (100, 40)];
const CHAT_WAIT: Duration = Duration::from_secs(15);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_chat_screenshots_draw_in_an_already_open_preview() {
    let scratch = Scratch::new();
    let chat = fixture_chat(&scratch).await;
    let mut server = Server::start(&scratch, false).await;
    let work = server.work();
    fs::create_dir_all(work.join("docs/help")).unwrap();
    fs::create_dir_all(work.join("docs/images")).unwrap();
    fs::write(work.join(DOCUMENT), INITIAL).unwrap();
    let client = server.client(VIEWER);
    let endpoint = Endpoint::Socket(server.socket.clone());
    let key = SessionKey::new(&machine(&server).await, &session_id(61));
    let result = tokio::task::spawn_blocking(move || {
        exercise_preview(&client, endpoint, &key, &work, &chat);
    })
    .await;
    server.stop().await;
    result.expect("Desk scenario");
}

fn exercise_preview(
    client: &Client,
    endpoint: Endpoint,
    key: &SessionKey,
    work: &Path,
    chat: &TcpListener,
) {
    client
        .create(&Create {
            id: key.id.to_string(),
            cwd: work.display().to_string(),
            provider: "fixture".into(),
            model: "fixture-model".into(),
            permissions: "full-access".into(),
            ..Create::default()
        })
        .unwrap();
    client.claim(&key.id).unwrap();
    let mut setup = Setup::new(Arc::new(ClientSource::new(config_for(endpoint, VIEWER))));
    setup.config.client = VIEWER.into();
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(common::calm())));
    rig.resize(1440.0, 900.0);
    rig.settle("the scratch session is selected and live", |desk| {
        desk.active_key() == Some(key)
            && desk.feed().is_some_and(|feed| {
                let snap = feed.snapshot();
                snap.status == Status::Live && Path::new(snap.facts.cwd.as_ref()) == work
            })
    });
    rig.desk().open_file(DOCUMENT, 0);
    rig.settle(
        "the editor has the nested document from the selected server",
        |desk| {
            desk.shown_file_tab_mut().is_some_and(|tab| {
                tab.session() == key && *tab.host.phase() == ev_desk::document::Phase::Ready
            })
        },
    );
    let source = rig.desk().views().shown.unwrap();
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    assert_ne!(source, preview);
    wait_for_draw(&mut rig, "the original document is drawn");
    assert!(
        painted(&mut rig)
            .iter()
            .any(|line| line.contains("Screenshots"))
    );

    let before = workspace_before(work);
    let pixel_sizes = SIZES.map(|(w, h)| (u32::from(w), u32::from(h)));
    let screenshots = pixel_sizes.map(|(w, h)| common::png(w, h));
    let incarnation = client.session(&key.id).unwrap().incarnation.unwrap();
    let attachments: Vec<_> = screenshots
        .iter()
        .zip(NAMES)
        .map(|(bytes, name)| {
            let mut a = client
                .upload_guarded(&key.id, &incarnation, "image/png", bytes, &mut |_| {})
                .unwrap();
            a.name = name.into();
            assert_eq!(a.reference, hash(bytes));
            assert_eq!(a.size, bytes.len() as u64);
            assert_eq!(a.mime, "image/png");
            a
        })
        .collect();
    assert_ne!(attachments[0].reference, attachments[1].reference);
    let expected = attachments
        .iter()
        .map(|a| json!({"ref":a.reference,"name":a.name,"mime":"image/png","size":a.size}))
        .collect::<Vec<_>>();
    assert_eq!(
        workspace_before(work),
        before,
        "upload must not write workspace files"
    );
    client
        .submit(
            &key.id,
            &Input {
                id: session_id(62),
                text: PROMPT.into(),
                mode: "queue".into(),
                attachments: attachments.clone(),
                ..Input::default()
            },
            None,
        )
        .unwrap();
    tokio::runtime::Handle::current().block_on(timeout_chat(chat, work, &expected, &before));

    for ((path, bytes), a) in SAVED.into_iter().zip(&screenshots).zip(&attachments) {
        let saved = fs::read(work.join(path)).unwrap();
        assert_eq!(&saved, bytes);
        assert_eq!(hash(&saved), a.reference);
        assert_eq!(client.blob(&key.id, &a.reference).unwrap(), *bytes);
    }
    assert!(!work.join(DESTINATIONS[0]).exists());
    assert_eq!(fs::read_dir(work.join("docs/images")).unwrap().count(), 2);

    // Edit the source of the existing companion only after both saves succeeded.
    rig.desk().show_view(source);
    let doc = rig
        .desk()
        .shown_file_tab_mut()
        .unwrap()
        .host
        .editor_mut()
        .document_mut();
    let len = doc.buffer().len();
    doc.text_event_in(
        &TextEvent::CommitReplacing {
            text: format!("{INITIAL}\n![First](../images/a.png)\n\n![Second](../images/b.png)\n"),
            range: (0, len),
        },
        Some(0..len),
        &ev_edit::doc::Cx::default(),
    );
    rig.desk().show_view(preview);
    rig.nudge();
    rig.settle("both saved images are ready in the same preview", |desk| {
        desk.views().shown == Some(preview)
            && SIZES
                .into_iter()
                .all(|size| preview_image(desk, size).is_some())
    });
    let expected = SIZES.map(|size| preview_image(rig.desk(), size).unwrap());
    assert_ne!(expected[0], expected[1]);
    let resolved: Vec<_> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .into_iter()
        .filter_map(|draw| match draw {
            Drawn::Image(_, _, key) => Some(key),
            Drawn::Instance(..) => None,
        })
        .collect();
    assert_eq!(resolved, expected, "final frame images in Markdown order");
    for (key, size) in resolved.into_iter().zip(pixel_sizes) {
        assert_eq!(
            rig.images.resolve(key).expect("drawn image pixels").size(),
            size
        );
    }
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn preview_image(desk: &Desk, (width, height): (u16, u16)) -> Option<ImageKey> {
    desk.shown_preview()?
        .view
        .surface()
        .shown_rows()
        .filter_map(|row| row.chunk)
        .flat_map(ev_draw::chunk::Chunk::images)
        .find(|image| {
            image.rect.w.to_bits() == f32::from(width).to_bits()
                && image.rect.h.to_bits() == f32::from(height).to_bits()
        })
        .map(|image| image.key)
}

fn workspace_before(work: &Path) -> [Vec<String>; 4] {
    assert_eq!(fs::read_to_string(work.join(DOCUMENT)).unwrap(), INITIAL);
    ["", "docs", "docs/help", "docs/images"].map(|dir| {
        let mut names = fs::read_dir(work.join(dir))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        names.sort();
        names
    })
}

// The providers.json, auth, HTTP and SSE shapes match ev-cli's fixture_chat.
async fn fixture_chat(scratch: &Scratch) -> TcpListener {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    fs::create_dir_all(scratch.path("home")).unwrap();
    for (file, value) in [
        (
            "home/providers.json",
            json!({
                "connections":[{"id":"fixture","name":"Fixture","adapter":"chat","base_url":url,"models":["fixture-model"]}],
                "defaults":{"work":{"connection":"fixture","model":"fixture-model"}}
            }),
        ),
        (
            "home/provider-fixture-auth.json",
            json!({"source":"key","adapter":"chat","destination":url,"key":"fixture-secret"}),
        ),
    ] {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(scratch.path(file))
            .unwrap()
            .write_all(value.to_string().as_bytes())
            .unwrap();
    }
    listener
}

async fn timeout_chat(
    chat: &TcpListener,
    work: &Path,
    expected: &[Value],
    before: &[Vec<String>; 4],
) {
    timeout(CHAT_WAIT, async {
        chat_reply(chat, |body| {
            assert_eq!(
                &workspace_before(work),
                before,
                "submit must not write workspace files"
            );
            for name in ["session_context", "save_attachment"] {
                assert!(
                    body["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|tool| tool["function"]["name"] == name)
                );
            }
            tool_call(
                "discover",
                "session_context",
                &json!({"section":"messages"}),
            )
        })
        .await;
        let mut refs = Vec::new();
        chat_reply(chat, |body| {
            assert_eq!(
                &workspace_before(work),
                before,
                "discovery must not write workspace files"
            );
            let context = tool_result(body, "discover");
            let input = context["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|message| message["text"] == PROMPT)
                .expect("delivered input");
            assert_eq!(input["attachments"], 2);
            assert_eq!(input["attachment_descriptors"], json!(expected));
            refs = input["attachment_descriptors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|descriptor| descriptor["ref"].as_str().unwrap().to_owned())
                .collect();
            tool_call(
                "save-first",
                "save_attachment",
                &json!({"ref":refs[0],"path":DESTINATIONS[0]}),
            )
        })
        .await;
        chat_reply(chat, |body| {
            check_save(body, "save-first", SAVED[0], &expected[0]);
            tool_call(
                "save-second",
                "save_attachment",
                &json!({"ref":refs[1],"path":DESTINATIONS[1]}),
            )
        })
        .await;
        chat_reply(chat, |body| {
            check_save(body, "save-second", SAVED[1], &expected[1]);
            json!({"role":"assistant","content":"Both screenshots saved."})
        })
        .await;
    })
    .await
    .expect("loopback chat did not complete");
}

fn tool_call(id: &str, name: &str, arguments: &Value) -> Value {
    json!({"role":"assistant","tool_calls":[{"index":0,"id":id,"type":"function",
        "function":{"name":name,"arguments":arguments.to_string()}}]})
}

fn tool_result(body: &Value, id: &str) -> Value {
    let message = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing result for {id}"));
    assert_eq!(message["role"], "tool");
    let content = message["content"].as_str().expect("text tool result");
    serde_json::from_str(content).unwrap_or_else(|error| panic!("{id}: {error}: {content}"))
}

fn check_save(body: &Value, id: &str, path: &str, descriptor: &Value) {
    assert_eq!(
        tool_result(body, id),
        json!({
            "ref":descriptor["ref"],"mime":"image/png","size":descriptor["size"],"path":path
        })
    );
}

async fn chat_reply(listener: &TcpListener, reply: impl FnOnce(&Value) -> Value) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert_eq!(line, "POST /v1/chat/completions HTTP/1.1\r\n");
    let (mut length, mut authorized) = (None, false);
    loop {
        line.clear();
        assert_ne!(
            reader.read_line(&mut line).await.unwrap(),
            0,
            "truncated headers"
        );
        if line == "\r\n" {
            break;
        }
        let header = line.trim_end().to_ascii_lowercase();
        if let Some(value) = header.strip_prefix("content-length: ") {
            length = Some(value.parse().unwrap());
        }
        authorized |= header == "authorization: bearer fixture-secret";
    }
    assert!(authorized);
    let mut bytes = vec![0; length.expect("request length")];
    reader.read_exact(&mut bytes).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["model"], "fixture-model");
    let delta = reply(&body);
    let finish = if delta.get("tool_calls").is_some() {
        "tool_calls"
    } else {
        "stop"
    };
    let first = json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let last = json!({"choices":[{"index":0,"delta":{},"finish_reason":finish}]});
    let usage = json!({"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":7}});
    let sse = format!("data: {first}\n\ndata: {last}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{sse}",
        sse.len()
    );
    reader
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .unwrap();
}
