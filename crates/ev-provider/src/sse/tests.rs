use super::read;
use crate::Error;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::Poll,
    time::Duration,
};

fn response(
    chunks: Vec<Vec<u8>>,
    pending_after_first: bool,
    polls: Arc<AtomicUsize>,
    delivered: Arc<AtomicUsize>,
) -> reqwest::Response {
    let mut chunks = chunks.into_iter();
    let body = futures_util::stream::poll_fn(move |_| {
        polls.fetch_add(1, Ordering::Relaxed);
        if pending_after_first && delivered.load(Ordering::Relaxed) > 0 {
            return Poll::Pending;
        }
        Poll::Ready(chunks.next().map(|chunk| {
            delivered.fetch_add(1, Ordering::Relaxed);
            Ok::<_, std::io::Error>(chunk)
        }))
    });
    http::Response::builder()
        .status(200)
        .header("Content-Type", "text/event-stream")
        .body(reqwest::Body::wrap_stream(body))
        .unwrap()
        .into()
}

#[test]
fn fragmented_utf8_crlf_emits_complete_events() {
    let polls = Arc::new(AtomicUsize::new(0));
    let delivered = Arc::new(AtomicUsize::new(0));
    let response = response(
        vec![
            b"data: {\"text\":\r".to_vec(),
            b"\ndata: \"caf\xc3".to_vec(),
            b"\xa9\"}\r".to_vec(),
            b"\n\r".to_vec(),
            b"\ndata: [DONE]\r\n\r\n".to_vec(),
            b"data: unexpected\n\n".to_vec(),
        ],
        false,
        Arc::clone(&polls),
        Arc::clone(&delivered),
    );
    let cancel = AtomicBool::new(false);
    let mut seen = Vec::new();
    crate::runtime().unwrap().block_on(async {
        tokio::time::timeout(
            Duration::from_secs(3),
            read(response, &cancel, |data| {
                seen.push(data.to_vec());
                if data == b"[DONE]" {
                    return Ok(true);
                }
                let value: serde_json::Value = serde_json::from_slice(data)?;
                assert_eq!(value["text"], "café");
                Ok(false)
            }),
        )
        .await
        .unwrap()
        .unwrap();
    });
    assert_eq!(
        seen,
        vec![
            "{\"text\":\n\"café\"}".as_bytes().to_vec(),
            b"[DONE]".to_vec()
        ]
    );
    assert_eq!(delivered.load(Ordering::Relaxed), 5);
    assert_eq!(polls.load(Ordering::Relaxed), 5);
}

#[test]
fn callback_outcome_preserves_chunk_cancellation_boundary() {
    #[derive(Clone, Copy)]
    enum Outcome {
        Stop,
        Fail,
        Cancel,
    }
    for outcome in [Outcome::Stop, Outcome::Fail, Outcome::Cancel] {
        let polls = Arc::new(AtomicUsize::new(0));
        let delivered = Arc::new(AtomicUsize::new(0));
        let response = response(
            vec![
                b"data: first\n\ndata: second\n\ndata: third\n\n".to_vec(),
                b"data: unexpected\n\n".to_vec(),
            ],
            matches!(outcome, Outcome::Cancel),
            Arc::clone(&polls),
            Arc::clone(&delivered),
        );
        let cancel = AtomicBool::new(false);
        let mut seen = Vec::new();
        let result = crate::runtime().unwrap().block_on(async {
            tokio::time::timeout(
                Duration::from_secs(3),
                read(response, &cancel, |data| {
                    seen.push(data.to_vec());
                    cancel.store(true, Ordering::Release);
                    match outcome {
                        Outcome::Stop if data == b"third" => Ok(true),
                        Outcome::Fail if data == b"second" => {
                            Err(Error::Protocol("fixture callback failed".into()))
                        }
                        _ => Ok(false),
                    }
                }),
            )
            .await
            .unwrap()
        });
        let mut expected = vec![b"first".to_vec(), b"second".to_vec()];
        if !matches!(outcome, Outcome::Fail) {
            expected.push(b"third".to_vec());
        }
        assert_eq!(seen, expected);
        assert_eq!(delivered.load(Ordering::Relaxed), 1);
        match outcome {
            Outcome::Stop => {
                result.unwrap();
                assert_eq!(polls.load(Ordering::Relaxed), 1);
            }
            Outcome::Fail => {
                assert!(
                    matches!(result, Err(Error::Protocol(message)) if message == "fixture callback failed")
                );
                assert_eq!(polls.load(Ordering::Relaxed), 1);
            }
            Outcome::Cancel => assert!(matches!(result, Err(Error::Cancelled))),
        }
    }
}
