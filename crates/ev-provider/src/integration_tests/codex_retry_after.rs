use super::*;
use std::time::SystemTime;

fn capacity(hint: &Value) -> String {
    capacity_with_headers(&json!({"rEtRy-AfTeR": hint}))
}

fn capacity_with_headers(headers: &Value) -> String {
    event(json!({
        "type": "response.failed",
        "response": {"error": {
            "code": "policy_capacity_unavailable",
            "message": "capacity unavailable",
            "headers": headers,
        }},
    }))
}

fn done() -> String {
    event(json!({
        "type": "response.completed",
        "response": {"output": [{
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "done"}],
        }]},
    }))
}

#[test]
fn expired_date_and_zero_are_valid_codex_retry_advice() {
    let http =
        r#"{"error":{"code":"policy_capacity_unavailable","message":"capacity unavailable"}}"#;
    for failure in [
        (200, "", capacity(&json!("Sun, 06 Nov 1994 08:49:37 GMT"))),
        (
            503,
            "Retry-After: Sun, 06 Nov 1994 08:49:37 GMT\r\n",
            http.into(),
        ),
        (200, "", capacity(&json!(0))),
        (200, "", capacity(&json!("\t 0 \t"))),
        (503, "Retry-After: 0\r\n", http.into()),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (endpoint, worker, _) = server_with_headers(vec![failure, (200, "", done())]);
        let mut scheduled = Vec::new();
        let response = codex_fixture(&temp, &endpoint)
            .complete(
                &Request::default(),
                &AtomicBool::new(false),
                &mut |progress| {
                    if let Progress::Retry { attempt, delay, .. } = progress {
                        scheduled.push((attempt, delay));
                    }
                },
            )
            .unwrap();
        assert_eq!(scheduled, [(2, Duration::ZERO)]);
        assert_eq!(response.stats.retries, 1);
        assert_eq!(response.message.text, "done");
        assert_eq!(worker.join().unwrap().len(), 2);
    }
}

#[test]
fn date_advice_reaches_both_schedulers_and_delays_wire_resend() {
    fn just_before_deadline() -> SystemTime {
        // Sun, 06 Nov 1994 08:49:36 GMT.
        SystemTime::UNIX_EPOCH + Duration::from_secs(784_111_776)
    }
    let http =
        r#"{"error":{"code":"policy_capacity_unavailable","message":"capacity unavailable"}}"#;
    for failure in [
        (200, "", capacity(&json!("Sun, 06 Nov 1994 08:49:37 GMT"))),
        (
            503,
            "Retry-After: Sun, 06 Nov 1994 08:49:37 GMT\r\n",
            http.into(),
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let times = Arc::new(std::sync::Mutex::new(Vec::new()));
        let arrivals = times.clone();
        let (endpoint, worker, _) =
            server_before_reply(vec![failure, (200, "", done())], move |_| {
                crate::lock(&arrivals).push(Instant::now());
            });
        let mut scheduled = Vec::new();
        let response = codex_fixture(&temp, &endpoint)
            .with_wall_time(just_before_deadline)
            .complete(
                &Request::default(),
                &AtomicBool::new(false),
                &mut |progress| {
                    if let Progress::Retry { attempt, delay, .. } = progress {
                        scheduled.push((attempt, delay));
                    }
                },
            )
            .unwrap();
        let wait = Duration::from_secs(1);
        assert_eq!(scheduled, [(2, wait)]);
        assert!(response.stats.retry_wait >= wait);
        assert_eq!(worker.join().unwrap().len(), 2);
        let times = crate::lock(&times);
        assert!(times[1].duration_since(times[0]) >= wait);
    }
}

#[test]
fn above_policy_codex_advice_never_schedules_an_early_resend() {
    let generic = r#"{"error":{"code":"server_error","message":"try later"}}"#;
    let special = r#"{"error":{"code":"policy_capacity_unavailable","message":"try later"}}"#;
    for (response, status, hint) in [
        (
            (200, "", capacity(&json!("120"))),
            0,
            Some(Duration::from_secs(120)),
        ),
        (
            (503, "Retry-After: 120\r\n", special.into()),
            503,
            Some(Duration::from_secs(120)),
        ),
        (
            (429, "Retry-After: 120\r\n", generic.into()),
            429,
            Some(Duration::from_secs(120)),
        ),
        (
            (503, "Retry-After: 11\r\n", generic.into()),
            503,
            Some(Duration::from_secs(11)),
        ),
        (
            (503, "Retry-After: 18446744073709551616\r\n", generic.into()),
            503,
            Some(Duration::MAX),
        ),
        (
            (
                200,
                "",
                capacity(&serde_json::from_str("18446744073709551616").unwrap()),
            ),
            0,
            Some(Duration::MAX),
        ),
        ((200, "", capacity(&json!("malformed"))), 0, None),
        (
            (503, "Retry-After: malformed\r\n", special.into()),
            503,
            None,
        ),
    ] {
        expect_no_retry(response, status, hint);
    }
}

#[test]
fn http_duplicate_retry_advice_uses_the_longest_valid_delay() {
    let body =
        r#"{"error":{"code":"policy_capacity_unavailable","message":"capacity unavailable"}}"#;
    for headers in [
        "Retry-After: 0\r\nretry-after: 120\r\n",
        "Retry-After: malformed\r\nRetry-After: 120\r\nRetry-After: 0\r\n",
    ] {
        expect_no_retry(
            (503, headers, body.into()),
            503,
            Some(Duration::from_secs(120)),
        );
    }
}

#[test]
fn sse_case_variant_retry_advice_uses_the_longest_valid_delay() {
    let response = capacity_with_headers(&json!({
        "Retry-After": "0",
        "rEtRy-AfTeR": "malformed",
        "retry-after": 120,
    }));
    expect_no_retry((200, "", response), 0, Some(Duration::from_secs(120)));
}

#[test]
fn sse_retry_advice_rejects_invalid_header_characters() {
    for hint in ["\n0\n", "\r0", "\u{000b}0", "\u{00a0}0"] {
        expect_no_retry((200, "", capacity(&json!(hint))), 0, None);
    }
}

const ENCODING_REFUSAL: &str =
    r#"{"error":{"code":"unsupported_content_encoding","message":"try plain JSON"}}"#;

fn large_request() -> Request {
    Request {
        instructions: "a long instruction file ".repeat(4096),
        ..Request::default()
    }
}

fn wire_used_compression(raw: &[u8]) -> bool {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    std::str::from_utf8(&raw[..split])
        .unwrap()
        .lines()
        .any(|header| header.eq_ignore_ascii_case("content-encoding: zstd"))
}

#[test]
fn compressed_refusals_wait_before_resending_plain() {
    let _compression = start_codex_compression_test();
    let request = Request {
        single_attempt: true,
        ..large_request()
    };
    for status in [400, 415] {
        codex::allow_compression();
        let temp = tempfile::tempdir().unwrap();
        let times = Arc::new(std::sync::Mutex::new(Vec::new()));
        let arrivals = times.clone();
        let (endpoint, worker, _) = server_before_reply(
            vec![
                (status, "Retry-After: 1\r\n", ENCODING_REFUSAL.into()),
                (200, "", done()),
            ],
            move |_| crate::lock(&arrivals).push(Instant::now()),
        );
        let mut notices = Vec::new();
        let response = codex_fixture(&temp, &endpoint)
            .complete(&request, &AtomicBool::new(false), &mut |progress| {
                if let Progress::Retry {
                    attempt,
                    reason,
                    delay,
                    ..
                } = progress
                {
                    assert_eq!(crate::lock(&times).len(), 1, "notice before plain resend");
                    notices.push((attempt, reason, delay));
                }
            })
            .unwrap();
        let sent = worker.join().unwrap();
        assert_eq!(
            sent.iter()
                .map(|raw| wire_used_compression(raw))
                .collect::<Vec<_>>(),
            [true, false]
        );
        let wait = Duration::from_secs(1);
        let times = crate::lock(&times);
        assert!(times[1].duration_since(times[0]) >= wait, "{status}");
        assert_eq!(notices, [(1, ev_protocol::RetryReason::Http(status), wait)]);
        assert!(response.stats.retry_wait >= wait, "{status}");
        assert_eq!(response.stats.retries, 0, "{status}");
    }
}

#[test]
fn compressed_refusals_above_policy_do_not_send_plain() {
    let _compression = start_codex_compression_test();
    let request = large_request();
    for status in [400, 415] {
        codex::allow_compression();
        let temp = tempfile::tempdir().unwrap();
        let (endpoint, worker, count) = server_with_headers(vec![
            (status, "Retry-After: 120\r\n", ENCODING_REFUSAL.into()),
            (200, "", done()),
        ]);
        let provider = codex_fixture(&temp, &endpoint);
        let cancel = AtomicBool::new(false);
        let error = provider
            .complete(&request, &cancel, &mut |_| {})
            .unwrap_err();
        assert!(matches!(error.cause(), Error::Provider {
            status: got, retry_after: Some(delay), ..
        } if *got == status && *delay == Duration::from_secs(120)));
        assert_eq!(count.load(Ordering::Acquire), 1);
        // a 415 disables compression without confirmation. a 400 does not.
        codex_fixture(&temp, &endpoint)
            .complete(&request, &cancel, &mut |_| {})
            .unwrap();
        let sent = worker.join().unwrap();
        assert_eq!(
            sent.iter()
                .map(|raw| wire_used_compression(raw))
                .collect::<Vec<_>>(),
            [true, status == 400],
        );
    }
}

fn expect_no_retry(response: (u16, &'static str, String), status: u16, hint: Option<Duration>) {
    let temp = tempfile::tempdir().unwrap();
    let (endpoint, worker, _) = server_with_headers(vec![response]);
    let cancel = AtomicBool::new(false);
    let mut scheduled = Vec::new();
    let error = codex_fixture(&temp, &endpoint)
        .complete(&Request::default(), &cancel, &mut |progress| {
            if let Progress::Retry { delay, .. } = progress {
                scheduled.push(delay);
                // a regression could schedule a long wait.
                cancel.store(true, Ordering::Release);
            }
        })
        .unwrap_err();
    assert!(scheduled.is_empty(), "scheduled {scheduled:?} for {hint:?}");
    assert!(
        matches!(error.cause(), Error::Provider {status: got, retry_after, ..} if *got == status && *retry_after == hint),
        "{error:?}"
    );
    assert_eq!(worker.join().unwrap().len(), 1);
}
