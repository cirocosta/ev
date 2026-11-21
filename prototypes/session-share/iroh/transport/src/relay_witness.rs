use super::*;
use iroh::{RelayMap, RelayUrl};
use iroh_relay::{
    server::{CertConfig, RelayConfig, Server, ServerConfig, TlsConfig},
    tls::CaTlsConfig,
};
use std::net::{Ipv4Addr, SocketAddr};
use tokio::sync::Barrier;

const TOKEN: [u8; 32] = [27; 32];
const FRAME: &[u8] =
    br#"{"v":1,"type":"snapshot","generation":"relay-demo","cursor":"1","rows":[],"before":null}"#;

async fn relay_endpoint(url: RelayUrl, trust: CaTlsConfig, host: bool) -> Result<Endpoint> {
    let map: RelayMap = [url].into_iter().collect();
    let ep = Endpoint::builder(presets::Minimal)
        .clear_ip_transports() // No direct UDP path exists for either endpoint.
        .relay_mode(RelayMode::Custom(map))
        .ca_tls_config(trust)
        .alpns(if host { vec![ALPN.to_vec()] } else { vec![] })
        .bind()
        .await?;
    assert!(ep.bound_sockets().is_empty());
    Ok(ep)
}

fn assert_selected_relay(conn: &Connection, url: &RelayUrl) -> (u64, u64) {
    assert_eq!(conn.alpn(), ALPN);
    let paths = conn.paths();
    assert_eq!(paths.len(), 1);
    let path = paths.iter().next().expect("opened relay path");
    assert!(path.is_selected());
    assert!(path.is_relay());
    assert!(!path.is_ip());
    assert_eq!(path.remote_addr(), &iroh::TransportAddr::Relay(url.clone()));
    let stats = path.stats();
    (stats.udp_tx.bytes, stats.udp_rx.bytes)
}

async fn run() -> Result<()> {
    let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
    let cert_der = cert.cert.der().clone();
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![cert_der.clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )?;
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let mut relay_config = RelayConfig::new(bind);
    relay_config.tls = Some(TlsConfig::new(
        bind,
        CertConfig::Manual { server_config: tls },
    ));
    let mut config = ServerConfig::default();
    config.relay = Some(relay_config);
    let relay = Server::spawn(config).await?;
    assert!(relay.quic_addr().is_none());
    assert!(relay.http_addr().expect("HTTP loopback").ip().is_loopback());
    let addr = relay.https_addr().expect("TLS loopback");
    assert!(addr.ip().is_loopback());
    let url: RelayUrl = format!("https://{addr}").parse()?;
    let trust = CaTlsConfig::custom_roots([cert_der]);
    let host = relay_endpoint(url.clone(), trust.clone(), true).await?;
    host.online().await;

    // This constructor is private/test-only. Public Invite::new from the
    // direct spike still rejects all relay addresses.
    let invite = Invite {
        addr: EndpointAddr::new(host.id()).with_relay_url(url.clone()),
        token: TOKEN,
    };
    assert_eq!(invite.addr.ip_addrs().count(), 0);
    let accept = host.clone();
    let host_url = url.clone();
    let server = tokio::spawn(async move {
        let barrier = Arc::new(Barrier::new(3));
        let mut running = JoinSet::new();
        for _ in 0..3 {
            let incoming = accept.accept().await.expect("incoming relay guest");
            let url = host_url.clone();
            let barrier = barrier.clone();
            running.spawn(async move {
                let conn = incoming.await?;
                let (send, mut recv) = conn.accept_bi().await?;
                let bytes = recv.read_to_end(MAX_REQUEST).await?;
                assert_eq!(Request::decode(&bytes, &TOKEN)?, Request::Snapshot);
                assert_selected_relay(&conn, &url);
                barrier.wait().await;
                let mut response = Responder {
                    send,
                    started: false,
                };
                response.start(ReplyStatus::Ok).await?;
                response.frame(FRAME).await?;
                drop(response);
                conn.closed().await;
                Ok::<_, Box<dyn Error + Send + Sync>>(conn.remote_id())
            });
        }
        let mut viewers = std::collections::BTreeSet::new();
        while let Some(res) = running.join_next().await {
            assert!(viewers.insert(res??), "viewer endpoint identity repeated");
        }
        assert_eq!(viewers.len(), 3);
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    });

    let mut guests = JoinSet::new();
    for _ in 0..3 {
        let (url, trust, invite) = (url.clone(), trust.clone(), invite.clone());
        guests.spawn(async move {
            let guest = Guest {
                endpoint: relay_endpoint(url.clone(), trust, false).await?,
            };
            let mut stream = guest.request(&invite, Request::Snapshot).await?;
            assert_eq!(stream.status, ReplyStatus::Ok);
            assert_eq!(stream.next_frame().await?.as_deref(), Some(FRAME));
            let (tx, rx) = assert_selected_relay(&stream.conn, &url);
            assert!(tx > 0 && rx > 0);
            println!("guest relay-only TLS path: tx={tx} bytes rx={rx} bytes");
            assert!(stream.next_frame().await?.is_none());
            drop(stream);
            guest.close().await;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        });
    }
    while let Some(result) = guests.join_next().await {
        result??;
    }
    server.await??;
    host.close().await;
    relay.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_guests_receive_one_reusable_invite_over_verified_local_tls_relay_only() {
    timeout(Duration::from_secs(12), run())
        .await
        .expect("relay smoke timed out")
        .unwrap();
}
