// Loopback-only experiment. Real owner Manager, real Iroh and browser HTTP.
// This is test startup, with no externally reachable listener.
use super::*;
use crate::guest_share::{Approval, capture};
use ev_iroh_bridge::LocalGateway;
use ev_iroh_spike::{Guest, Host, ReplyStatus, Request};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const GEN: &str = "real_owner_fixture";
const PROMPT: &str = "Owner fixture: Can you show the approved transcript?";
const REPLY: &str = "Owner fixture: This reply came from a real EV session.";
const NEXT: &str = "Owner fixture: A new approved message after the snapshot.";

fn io_failure(reason: &'static str) -> std::io::Error {
    std::io::Error::other(reason)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn real_owner_manager_through_native_iroh_and_browser_gateway() {
    let script = Script::new(vec![Message {
        role: "assistant".into(),
        text: REPLY.into(),
        ..Default::default()
    }]);
    let (root, manager, session) = fixture(&script);
    session.claim("controller").unwrap();
    let first = input(PROMPT);
    session.submit("controller", first.clone()).unwrap();
    done(&session);
    let assistant_seq = session
        .events()
        .iter()
        .find(|e| e["message"]["text"] == REPLY)
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let next = input(NEXT);
    let approved = Arc::new(
        Approval::new(
            session.info()["id"].as_str().unwrap().to_owned(),
            GEN.into(),
            [(first.id, first.text), (next.id.clone(), next.text.clone())].into(),
            [(assistant_seq, REPLY.into())].into(),
        )
        .unwrap(),
    );
    let (watching, ready) = tokio::sync::watch::channel(false);
    let host_manager = manager.clone();
    let host = Host::bind([0xd3; 32], move |request, mut out| {
        let (manager, approved, watching) =
            (host_manager.clone(), approved.clone(), watching.clone());
        async move {
            if !matches!(request, Request::Snapshot | Request::Events { .. }) {
                return out.start(ReplyStatus::Resnapshot).await;
            }
            if let Request::Events { generation, .. } = &request
                && generation != GEN
            {
                return out.start(ReplyStatus::Resnapshot).await;
            }
            let private = tokio::task::spawn_blocking(move || {
                let mut c =
                    capture(&manager, &approved).map_err(|_| io_failure("owner capture failed"))?;
                let snapshot: Value = serde_json::from_slice(&c.snapshot)?;
                let cursor = snapshot["cursor"]
                    .as_str()
                    .ok_or(io_failure("missing guest cursor"))?
                    .parse::<u64>()?;
                let Request::Events { after, .. } = request else {
                    return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(Some(vec![
                        c.snapshot,
                    ]));
                };
                if after > cursor {
                    return Ok(None);
                }
                // An event stream request captures one new exact cut, then drains
                // real post-cut durable records only. The held fixture write
                // below ensures this covers the append/snapshot race.
                watching.send_replace(true);
                if cursor == 2 {
                    for _ in 0..12 {
                        if !c.test_next_durable() {
                            return Err(io_failure("owner follow stalled").into());
                        }
                        let updated: Value = serde_json::from_slice(&c.test_snapshot()?)?;
                        if updated["cursor"] == "3" {
                            return Ok(Some(frames(after, updated)?));
                        }
                    }
                    return Err(io_failure("approved fixture append not found").into());
                }
                Ok(Some(frames(after, snapshot)?))
            })
            .await??;
            let Some(frames) = private else {
                return out.start(ReplyStatus::Resnapshot).await;
            };
            out.start(ReplyStatus::Ok).await?;
            for frame in frames {
                out.frame(&frame).await?;
            }
            Ok(())
        }
    })
    .await
    .unwrap();
    let invite = host.invite();
    let native = Guest::bind().await.unwrap();
    let mut direct = native.request(&invite, Request::Snapshot).await.unwrap();
    assert_eq!(direct.status, ReplyStatus::Ok);
    let actual = direct.next_frame().await.unwrap().unwrap();
    let parsed: Value = serde_json::from_slice(&actual).unwrap();
    assert_eq!(parsed["cursor"], "2");
    assert_eq!(parsed["rows"][0]["text"], PROMPT);
    assert_eq!(parsed["rows"][1]["text"], REPLY);
    drop(direct);

    let dist = std::env::var_os("EV_GUEST_BROWSER_DIST").map(PathBuf::from);
    let gateway = LocalGateway::spawn(Guest::bind().await.unwrap(), invite, dist)
        .await
        .unwrap();
    let addr = gateway.addr;
    let snapshot = http(addr, "/share/v1/sessions/demo/snapshot").await;
    let body = snapshot.split_once("\r\n\r\n").unwrap().1;
    assert_eq!(body.as_bytes(), actual);

    // Use the real React frontend when a browser runner is supplied;
    // otherwise drive its same-origin endpoint over real HTTP in tests.
    let script = std::env::var_os("EV_GUEST_BROWSER_SCRIPT");
    let driving = async {
        if let Some(script) = script {
            let status = tokio::task::spawn_blocking(move || {
                std::process::Command::new("node")
                    .arg(script)
                    .arg(format!("http://{addr}/?transport=loopback"))
                    .status()
            })
            .await
            .unwrap()
            .unwrap();
            assert!(status.success(), "browser verification failed");
        } else {
            let body = http(
                addr,
                &format!("/share/v1/sessions/demo/events?generation={GEN}&after=2"),
            )
            .await;
            assert!(body.starts_with("HTTP/1.1 200"));
            assert!(body.contains(NEXT));
            assert!(body.contains("\"cursor\":\"3\""));
            assert!(body.contains("\"type\":\"caught_up\""));
            assert!(!body.contains("private fixture reply"));
        }
    };
    let owner = async {
        let mut ready = ready;
        tokio::time::timeout(Duration::from_secs(10), ready.wait_for(|v| *v))
            .await
            .unwrap()
            .unwrap();
        let owner = session.clone();
        tokio::task::spawn_blocking(move || owner.submit("controller", next))
            .await
            .unwrap()
            .unwrap();
    };
    tokio::join!(driving, owner);
    let replayed = http(
        addr,
        &format!("/share/v1/sessions/demo/events?generation={GEN}&after=2"),
    )
    .await;
    assert!(replayed.starts_with("HTTP/1.1 200"));
    assert_eq!(replayed.matches(NEXT).count(), 1);
    assert!(replayed.contains("\"id\":\"m_3\""));
    let retained = http(
        addr,
        &format!("/share/v1/sessions/demo/events?generation={GEN}&after=3"),
    )
    .await;
    assert!(retained.starts_with("HTTP/1.1 200"));
    assert!(retained.contains("\"type\":\"caught_up\""));
    assert!(!retained.contains("\"type\":\"delta\""));
    assert!(!retained.contains(NEXT));
    let rejected = http(
        addr,
        "/share/v1/sessions/demo/events?generation=unapproved&after=3",
    )
    .await;
    assert!(rejected.starts_with("HTTP/1.1 409"));
    let owner_api = http(addr, "/v1/sessions").await;
    assert!(owner_api.starts_with("HTTP/1.1 404"));
    drop(session);
    gateway.stop();
    native.close().await;
    host.close().await;
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn frames(
    after: u64,
    snapshot: Value,
) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error + Send + Sync>> {
    let rows = snapshot["rows"]
        .as_array()
        .ok_or(io_failure("missing projected rows"))?;
    let after_usize = usize::try_from(after)?;
    let new = rows
        .get(after_usize..)
        .ok_or(io_failure("guest cursor ahead"))?;
    let mut frames = Vec::new();
    let mut cursor = after;
    for row in new {
        frames.push(serde_json::to_vec(&json!({
            "v":1,"type":"delta","generation":GEN,"after":cursor.to_string(),
            "cursor":(cursor+1).to_string(), "changes":[{"op":"upsert","row":row}]
        }))?);
        cursor += 1;
    }
    frames.push(serde_json::to_vec(&json!({
        "v":1,"type":"active","generation":GEN,"at":cursor.to_string(),"serial":"0","value":null
    }))?);
    frames.push(serde_json::to_vec(&json!({
        "v":1,"type":"caught_up","generation":GEN,"cursor":cursor.to_string()
    }))?);
    Ok(frames)
}

async fn http(addr: std::net::SocketAddr, path: &str) -> String {
    tokio::time::timeout(Duration::from_secs(8), async {
        let mut io = tokio::net::TcpStream::connect(addr).await.unwrap();
        io.write_all(
            format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
        let mut result = Vec::new();
        io.read_to_end(&mut result).await.unwrap();
        String::from_utf8(result).unwrap()
    })
    .await
    .unwrap()
}
