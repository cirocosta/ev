use super::*;
use std::time::SystemTime;

fn capacity(hint: Value) -> String {
    event(json!({
        "type": "response.failed",
        "response": {"error": {
            "code": "policy_capacity_unavailable",
            "message": "capacity unavailable",
            "headers": {"rEtRy-AfTeR": hint},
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
        (200, "", capacity(json!("Sun, 06 Nov 1994 08:49:37 GMT"))),
        (
            503,
            "Retry-After: Sun, 06 Nov 1994 08:49:37 GMT\r\n",
            http.into(),
        ),
        (200, "", capacity(json!(0))),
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
        (200, "", capacity(json!("Sun, 06 Nov 1994 08:49:37 GMT"))),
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
            (200, "", capacity(json!("120"))),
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
                capacity(serde_json::from_str("18446744073709551616").unwrap()),
            ),
            0,
            Some(Duration::MAX),
        ),
        ((200, "", capacity(json!("malformed"))), 0, None),
        (
            (503, "Retry-After: malformed\r\n", special.into()),
            503,
            None,
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (endpoint, worker, _) = server_with_headers(vec![response]);
        let cancel = AtomicBool::new(false);
        let mut scheduled = Vec::new();
        let error = codex_fixture(&temp, &endpoint)
            .complete(&Request::default(), &cancel, &mut |progress| {
                if let Progress::Retry { delay, .. } = progress {
                    scheduled.push(delay);
                    // a regression can schedule a minute; no resend should follow.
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
}
