use ev_iroh_spike::{Guest, Host, Invite, MAX_FRAME_BYTES, ReplyStatus, Request};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Barrier, time::timeout};

const TOKEN: [u8; 32] = [7; 32];
const SNAPSHOT: &[u8] =
    br#"{"v":1,"type":"snapshot","generation":"demo","cursor":"2","rows":[],"before":null}"#;
const ACTIVE: &[u8] =
    br#"{"v":1,"type":"active","generation":"demo","at":"2","serial":"1","value":null}"#;
const CAUGHT_UP: &[u8] = br#"{"v":1,"type":"caught_up","generation":"demo","cursor":"2"}"#;
const ENDED: &[u8] = br#"{"v":1,"type":"ended","generation":"demo","reason":"sharing_ended"}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_independent_guests_reuse_one_invite_simultaneously() {
    let ready = Arc::new(Barrier::new(3));
    let host = Host::bind(TOKEN, move |request, mut response| {
        let ready = ready.clone();
        async move {
            assert_eq!(request, Request::Snapshot);
            // A server that serializes admission deadlocks this barrier.
            ready.wait().await;
            response.start(ReplyStatus::Ok).await?;
            response.frame(SNAPSHOT).await
        }
    })
    .await
    .unwrap();
    let invite = host.invite();
    let address = invite.endpoint_addr();
    assert_eq!(address.relay_urls().count(), 0);
    assert!(address.ip_addrs().all(|addr| addr.ip().is_loopback()));
    let mut guests = tokio::task::JoinSet::new();
    for _ in 0..3 {
        let invite = invite.clone();
        guests.spawn(async move {
            let guest = Guest::bind().await.unwrap();
            let mut stream = guest.request(&invite, Request::Snapshot).await.unwrap();
            assert_eq!(stream.status, ReplyStatus::Ok);
            assert_eq!(
                stream.next_frame().await.unwrap().as_deref(),
                Some(SNAPSHOT)
            );
            assert!(stream.next_frame().await.unwrap().is_none());
            drop(stream);
            guest.close().await;
        });
    }
    timeout(Duration::from_secs(6), async {
        while let Some(result) = guests.join_next().await {
            result.unwrap();
        }
    })
    .await
    .unwrap();
    host.close().await;
}

#[tokio::test]
async fn explicit_cursor_status_and_streamed_terminal_frame() {
    let host = Host::bind(TOKEN, |request, mut response| async move {
        match request {
            Request::Events { generation, after } if generation == "demo" && after == 2 => {
                response.start(ReplyStatus::Ok).await?;
                for frame in [ACTIVE, CAUGHT_UP, ENDED] {
                    response.frame(frame).await?;
                }
            }
            Request::Snapshot => {
                response.start(ReplyStatus::Ok).await?;
                response.frame(SNAPSHOT).await?;
            }
            _ => response.start(ReplyStatus::Resnapshot).await?,
        }
        Ok(())
    })
    .await
    .unwrap();
    let guest = Guest::bind().await.unwrap();
    let invite = host.invite();
    let history = Request::History {
        generation: "stale".into(),
        at: 2,
        before: "page_1".into(),
    };
    let mut stale = guest.request(&invite, history).await.unwrap();
    assert_eq!(stale.status, ReplyStatus::Resnapshot);
    assert!(stale.next_frame().await.unwrap().is_none());
    let mut follow = guest
        .request(
            &invite,
            Request::Events {
                generation: "demo".into(),
                after: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(follow.status, ReplyStatus::Ok);
    for frame in [ACTIVE, CAUGHT_UP, ENDED] {
        assert_eq!(follow.next_frame().await.unwrap().as_deref(), Some(frame));
    }
    assert!(follow.next_frame().await.unwrap().is_none());
    guest.close().await;
    host.close().await;
}

#[tokio::test]
async fn invalid_token_is_rejected_before_dispatch_and_response_bound_is_checked() {
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let host = Host::bind(TOKEN, move |_, mut response| {
        let hits = count.clone();
        async move {
            hits.fetch_add(1, Ordering::Relaxed);
            response.start(ReplyStatus::Ok).await?;
            let oversized = vec![b'!'; MAX_FRAME_BYTES + 1];
            assert!(response.frame(&oversized).await.is_err());
            response.frame(SNAPSHOT).await
        }
    })
    .await
    .unwrap();
    let guest = Guest::bind().await.unwrap();
    let invite = host.invite();
    let bad = Invite::new(invite.endpoint_addr().clone(), [2; 32]).unwrap();
    assert!(guest.request(&bad, Request::Snapshot).await.is_err());
    assert_eq!(hits.load(Ordering::Relaxed), 0);
    let mut stream = guest.request(&invite, Request::Snapshot).await.unwrap();
    assert_eq!(
        stream.next_frame().await.unwrap().as_deref(),
        Some(SNAPSHOT)
    );
    assert!(stream.next_frame().await.unwrap().is_none());
    assert_eq!(hits.load(Ordering::Relaxed), 1);
    guest.close().await;
    host.close().await;
}
