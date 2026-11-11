use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::{net::TcpStream, sync::oneshot, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

use super::*;

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;
const WAIT: Duration = Duration::from_secs(5);

struct Relay {
    addr: std::net::SocketAddr,
    // dropping it shuts the relay down.
    #[allow(dead_code)]
    stop: oneshot::Sender<()>,
}

async fn start(wait: Duration) -> Relay {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel();
    tokio::spawn(run(
        listener,
        async {
            let _ = stopped.await;
        },
        wait,
    ));
    Relay { addr, stop }
}

fn key(n: u8) -> String {
    format!("{}{n}", "k".repeat(31))
}

impl Relay {
    async fn open(&self, path: &str) -> Ws {
        let url = format!("ws://{}{path}", self.addr);
        timeout(WAIT, connect_async(url)).await.unwrap().unwrap().0
    }

    async fn status(&self, path: &str) -> u16 {
        let url = format!("ws://{}{path}", self.addr);
        match timeout(WAIT, connect_async(url)).await.unwrap() {
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                response.status().as_u16()
            }
            other => panic!("{path} was not refused: {:?}", other.map(|_| ())),
        }
    }

    /// A registered server, and its control socket.
    async fn server(&self, key: &str) -> Ws {
        self.open(&format!("/v1/serve/{key}")).await
    }

    /// A client spliced to a server's data socket: (client, server).
    async fn pair(&self, key: &str, control: &mut Ws) -> (Ws, Ws) {
        let client = self.open(&format!("/v1/connect/{key}")).await;
        let id = incoming(control).await;
        (client, self.open(&format!("/v1/accept/{id}")).await)
    }
}

async fn incoming(control: &mut Ws) -> String {
    let Message::Binary(notice) = recv(control).await else {
        panic!("not binary")
    };
    let notice: serde_json::Value = serde_json::from_slice(&notice).unwrap();
    notice["incoming"].as_str().unwrap().to_owned()
}

async fn recv(ws: &mut Ws) -> Message {
    loop {
        match timeout(WAIT, ws.next()).await.unwrap().unwrap().unwrap() {
            Message::Ping(_) | Message::Pong(_) => {}
            message => return message,
        }
    }
}

/// Whether the socket ends within a second, by close frame or by drop.
async fn ends(ws: &mut Ws) -> bool {
    timeout(Duration::from_secs(1), async {
        loop {
            match ws.next().await {
                None | Some(Err(_) | Ok(Message::Close(_))) => return,
                Some(Ok(_)) => {}
            }
        }
    })
    .await
    .is_ok()
}

fn binary(bytes: Vec<u8>) -> Message {
    Message::Binary(bytes.into())
}

#[test]
fn keys_have_32_to_64_lowercase_letters_and_digits() {
    assert!(valid_key(&"a".repeat(32)) && valid_key(&"9".repeat(64)));
    for bad in [
        "",
        &"a".repeat(31),
        &"a".repeat(65),
        &"A".repeat(32),
        &"-".repeat(32),
    ] {
        assert!(!valid_key(bad), "{bad}");
    }
}

#[tokio::test]
async fn a_pair_forwards_messages_unchanged_and_in_order() {
    let relay = start(CONNECT_WAIT).await;
    let mut control = relay.server(&key(1)).await;
    let (mut client, mut server) = relay.pair(&key(1), &mut control).await;
    let big = vec![7; 64 * 1024];
    for message in [vec![1, 2], vec![], big.clone(), vec![3]] {
        client.send(binary(message.clone())).await.unwrap();
        assert_eq!(recv(&mut server).await, binary(message));
    }
    server.send(binary(big.clone())).await.unwrap();
    server.send(binary(vec![])).await.unwrap();
    assert_eq!(recv(&mut client).await, binary(big));
    assert_eq!(recv(&mut client).await, binary(vec![]));
}

#[tokio::test]
async fn closing_either_side_closes_the_other() {
    let relay = start(CONNECT_WAIT).await;
    let mut control = relay.server(&key(1)).await;
    let (mut client, mut server) = relay.pair(&key(1), &mut control).await;
    client.close(None).await.unwrap();
    assert!(ends(&mut server).await);
    let (mut client, mut server) = relay.pair(&key(1), &mut control).await;
    server.close(None).await.unwrap();
    assert!(ends(&mut client).await);
}

#[tokio::test]
async fn refuses_unknown_keys_ids_and_bad_keys() {
    let relay = start(CONNECT_WAIT).await;
    assert_eq!(relay.status(&format!("/v1/connect/{}", key(1))).await, 404);
    assert_eq!(
        relay
            .status(&format!("/v1/accept/{}", "0".repeat(32)))
            .await,
        404
    );
    for bad in ["short", &"A".repeat(32), &"a".repeat(65)] {
        assert_eq!(relay.status(&format!("/v1/serve/{bad}")).await, 404);
        assert_eq!(relay.status(&format!("/v1/connect/{bad}")).await, 404);
    }
}

#[tokio::test]
async fn a_pending_connect_expires() {
    let relay = start(Duration::from_millis(100)).await;
    let mut control = relay.server(&key(1)).await;
    let mut client = relay.open(&format!("/v1/connect/{}", key(1))).await;
    let id = incoming(&mut control).await;
    assert!(ends(&mut client).await);
    assert_eq!(relay.status(&format!("/v1/accept/{id}")).await, 404);
}

#[tokio::test]
async fn a_second_registration_replaces_the_first() {
    let relay = start(CONNECT_WAIT).await;
    let mut first = relay.server(&key(1)).await;
    let mut second = relay.server(&key(1)).await;
    assert!(ends(&mut first).await);
    let _client = relay.open(&format!("/v1/connect/{}", key(1))).await;
    incoming(&mut second).await;
}

#[tokio::test]
async fn a_text_message_closes_the_socket() {
    let relay = start(CONNECT_WAIT).await;
    let mut control = relay.server(&key(1)).await;
    control.send(Message::Text("hi".into())).await.unwrap();
    assert!(ends(&mut control).await);
    let mut control = relay.server(&key(2)).await;
    let (mut client, mut server) = relay.pair(&key(2), &mut control).await;
    client.send(Message::Text("hi".into())).await.unwrap();
    assert!(ends(&mut client).await && ends(&mut server).await);
}

#[tokio::test]
async fn an_oversized_message_closes_the_pair() {
    let relay = start(CONNECT_WAIT).await;
    let mut control = relay.server(&key(1)).await;
    let (mut client, mut server) = relay.pair(&key(1), &mut control).await;
    client.send(binary(vec![0; MAX_MESSAGE + 1])).await.unwrap();
    assert!(ends(&mut server).await && ends(&mut client).await);
}

#[tokio::test]
async fn a_sender_stalls_while_the_reader_does_not_read() {
    let relay = start(CONNECT_WAIT).await;
    let mut control = relay.server(&key(1)).await;
    let (mut client, _server) = relay.pair(&key(1), &mut control).await;
    // 256 MiB would fit if the relay queued without bound; the sockets'
    // buffers and the relay's one-message queues hold a few MiB.
    let mut sent = 0;
    while sent < 4096 {
        let message = client.send(binary(vec![0; 64 * 1024]));
        if timeout(Duration::from_millis(500), message).await.is_err() {
            break;
        }
        sent += 1;
    }
    assert!(sent < 1024, "sent {sent} messages without a reader");
}
