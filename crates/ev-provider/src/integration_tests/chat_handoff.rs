//! Loopback oracles for the chat accumulator's terminal handoff.
use super::*;
use std::{collections::VecDeque, thread::JoinHandle};

struct Fixture {
    url: String,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Vec<Vec<u8>>>>,
}
impl Fixture {
    fn new(responses: Vec<(u16, String)>) -> Self {
        Self::with_content_type(responses, "text/event-stream")
    }
    fn with_content_type(responses: Vec<(u16, String)>, content_type: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/chat", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let worker = std::thread::spawn(move || {
            let mut responses = VecDeque::from(responses);
            let mut requests = Vec::new();
            let until = Instant::now() + Duration::from_secs(15);
            while !stopped.load(Ordering::Acquire) && Instant::now() < until {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        requests.push(read_request(&mut stream));
                        // an incorrect extra retry must be detectable, not hit a closed listener.
                        let (status, body) =
                            responses.pop_front().unwrap_or_else(|| (200, finish()));
                        write!(stream, "HTTP/1.1 {status} fixture\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(e) => panic!("fixture accept: {e}"),
                }
            }
            requests
        });
        Self {
            url,
            stop,
            worker: Some(worker),
        }
    }
    fn finish(mut self) -> Vec<Vec<u8>> {
        self.stop.store(true, Ordering::Release);
        self.worker.take().unwrap().join().unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
#[allow(clippy::needless_pass_by_value)] // fixture builders accept inline JSON values.
fn delta(value: Value, finish: Value) -> String {
    event(json!({"choices":[{"index":0,"delta":value,"finish_reason":finish}]}))
}
fn tokens() -> Usage {
    Usage {
        input_tokens: 17,
        output_tokens: 9,
        cached_input_tokens: 4,
        reasoning_tokens: 3,
        cost_usd: 0.25,
        ..Usage::default()
    }
}
fn metered() -> String {
    event(
        json!({"choices":[{"index":0,"delta":{},"finish_reason":null}],"usage":{
        "prompt_tokens":17,"completion_tokens":9,"prompt_tokens_details":{"cached_tokens":4},
        "completion_tokens_details":{"reasoning_tokens":3},"cost":0.25}}),
    )
}
#[allow(clippy::needless_pass_by_value)] // fixture builders accept inline JSON values.
fn fault(code: Value) -> String {
    event(json!({"error":{"code":code,"message":"failed fixture-key"}}))
}
fn run(
    responses: Vec<(u16, String)>,
    single_attempt: bool,
) -> (Result<Response, Error>, Vec<Progress>, Vec<Vec<u8>>) {
    let fixture = Fixture::new(responses);
    let provider = chat(fixture.url.clone());
    let mut progress = Vec::new();
    let result = provider.complete(
        &Request {
            single_attempt,
            ..Request::default()
        },
        &AtomicBool::new(false),
        &mut |p| progress.push(p),
    );
    progress.retain(|p| !matches!(p, Progress::Retry { .. }));
    (result, progress, fixture.finish())
}
#[test]
fn usage_on_error_frame_is_counted_once_across_a_retry() {
    let failed = event(json!({"error":{"code":"server_error","message":"retry"},
        "usage":{"prompt_tokens":17,"completion_tokens":9,
            "prompt_tokens_details":{"cached_tokens":4,"cache_write_tokens":2}}}));
    let success = event(
        json!({"choices":[{"index":0,"delta":{},"finish_reason":null}],
        "usage":{"prompt_tokens":8,"completion_tokens":1,
            "prompt_tokens_details":{"cached_tokens":0,"cache_write_tokens":0}}}),
    ) + &finish();
    let (result, _, requests) = run(vec![(200, failed), (200, success)], false);
    let response = result.unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        (response.usage.input_tokens, response.usage.output_tokens),
        (25, 10)
    );
    assert_eq!(
        (
            response.usage.cached_input_tokens,
            response.usage.cache_write_tokens
        ),
        (4, 2)
    );
    assert_eq!(
        response.stats.cache.unwrap().reported,
        CacheReported {
            read: true,
            write: true
        }
    );
}
#[test]
fn a_call_reports_the_cache_counts_of_the_attempt_that_answered() {
    let reported = |response: &Response| response.stats.cache.map(|cache| cache.reported);
    // the first attempt counted cached input and broke off; the second
    // answered without a count.
    let cut = metered() + &delta(json!({"reasoning":"started"}), Value::Null);
    let (result, _, requests) = run(vec![(200, cut), (200, finish())], false);
    let response = result.unwrap();
    assert_eq!((requests.len(), response.stats.retries), (2, 1));
    // the usage sums both attempts; the report is of the answer alone.
    assert_eq!(response.usage.cached_input_tokens, 4);
    assert_eq!(reported(&response), Some(CacheReported::default()));
    let (result, _, _) = run(vec![(200, metered() + &finish())], false);
    assert_eq!(
        reported(&result.unwrap()),
        Some(CacheReported {
            read: true,
            write: false
        })
    );
}
#[test]
fn a_usage_without_counts_after_one_with_them_keeps_what_was_reported() {
    // explicit zeros, then a final usage of the same answer without them.
    let counted = event(
        json!({"choices":[{"index":0,"delta":{"content":"answer"},"finish_reason":null}],
        "usage":{"prompt_tokens":17,"completion_tokens":9,
            "prompt_tokens_details":{"cached_tokens":0,"cache_write_tokens":0}}}),
    );
    let last = event(
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":17,"completion_tokens":9}}),
    );
    let (result, _, requests) = run(vec![(200, counted + &last + "data: [DONE]\n\n")], false);
    let response = result.unwrap();
    assert_eq!((requests.len(), response.stats.retries), (1, 0));
    assert_eq!(
        response.stats.cache.map(|cache| cache.reported),
        Some(CacheReported {
            read: true,
            write: true
        })
    );
}
#[test]
fn retries_preserve_wire_key_lookup_usage_and_callback_order() {
    let fixture = Fixture::new(vec![
        (503, json!({"error":{"message":"busy"}}).to_string()),
        (
            200,
            metered() + &delta(json!({"reasoning_content":"thinking"}), Value::Null) + &finish(),
        ),
    ]);
    let lookups = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&lookups);
    let mut config = chat::Config::new(
        "fixture".into(),
        "m".into(),
        fixture.url.clone(),
        Arc::new(move || {
            counted.fetch_add(1, Ordering::Relaxed);
            Ok("fixture-key".into())
        }),
    );
    config.headers.insert("X-Fixture".into(), "handoff".into());
    let provider = chat::Chat::new(config).unwrap();
    let mut progress = Vec::new();
    let request = Request {
        instructions: "instructions".into(),
        messages: vec![Arc::new(Message {
            role: "user".into(),
            text: "question".into(),
            ..Message::default()
        })],
        max_output_tokens: Some(128),
        ..Request::default()
    };
    let expected_body = provider.body(&request).unwrap();
    let result = provider.complete(&request, &AtomicBool::new(false), &mut |p| progress.push(p));
    let requests = fixture.finish();
    let response = result.unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
    let split = requests[0]
        .windows(4)
        .position(|b| b == b"\r\n\r\n")
        .unwrap()
        + 4;
    assert_eq!(
        serde_json::from_slice::<Value>(&requests[0][split..]).unwrap(),
        expected_body
    );
    let head = String::from_utf8_lossy(&requests[0][..split]).to_ascii_lowercase();
    assert!(head.contains("authorization: bearer fixture-key\r\n"));
    assert!(head.contains("x-fixture: handoff\r\n"));
    assert_eq!(lookups.load(Ordering::Relaxed), 1);
    assert_eq!(response.message.text, "answer");
    assert_eq!(response.usage, tokens());
    assert_eq!(response.stats.retries, 1);
    assert!(response.stats.retry_wait > Duration::ZERO);
    let Progress::Retry {
        attempt,
        delay,
        error,
        limit,
        reason,
    } = progress.remove(0)
    else {
        panic!("the retry comes first");
    };
    assert_eq!(attempt, 2);
    assert!(limit.is_some());
    assert_eq!(reason, ev_protocol::RetryReason::Http(503));
    assert!(
        (Duration::from_millis(200)..=Duration::from_millis(250)).contains(&delay),
        "{delay:?}"
    );
    assert_eq!(
        error,
        "provider HTTP 503: busy; the provider failed; retry later"
    );
    assert_eq!(
        progress,
        vec![
            Progress::Thinking,
            Progress::Reasoning("thinking".into()),
            Progress::Text("answer".into())
        ]
    );
}
#[test]
fn exhaustion_and_single_attempt_keep_last_attempt_usage() {
    for (single_attempt, attempts) in [(false, 5), (true, 1)] {
        let body = metered() + &fault(json!(503));
        let (result, progress, requests) = run(vec![(200, body); attempts], single_attempt);
        let error = result.unwrap_err();
        assert_eq!(requests.len(), attempts);
        assert_eq!(progress, vec![]);
        let mut expected = Usage::default();
        for _ in 0..attempts {
            expected.add(tokens());
        }
        assert_eq!(error.usage(), expected);
        assert!(
            matches!(error.cause(), Error::Provider { status: 0, code, message, .. }
            if code == "503" && message.starts_with("failed [redacted]"))
        );
    }
}
#[test]
fn preoutput_read_and_overload_retries_accumulate_usage() {
    for body in [metered(), metered() + &fault(json!("server_is_overloaded"))] {
        let (result, progress, requests) = run(vec![(200, body), (200, finish())], false);
        let response = result.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(response.stats.retries, 1);
        assert_eq!(response.usage, tokens());
        assert_eq!(progress, vec![Progress::Text("answer".into())]);
    }
    let body = delta(json!({}), json!("stop")) + &metered() + &fault(json!(503));
    let (result, _, requests) = run(vec![(200, body), (200, finish())], false);
    assert_eq!(requests.len(), 2);
    assert_eq!(result.unwrap().usage, tokens());
}
#[test]
fn streamed_overload_recovers_without_replaying_the_turn() {
    let failed = metered()
        + &delta(json!({"content":"discard me"}), Value::Null)
        + &fault(json!("server_is_overloaded"));
    let (result, _, requests) = run(vec![(200, failed), (200, finish())], false);
    let response = result.unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
    assert_eq!(response.message.text, "answer");
    assert_eq!(response.stats.retries, 1);
    assert_eq!(response.usage, tokens());
}

#[test]
fn streamed_transient_failures_reset_every_output_form() {
    for output in [
        json!({"content":"partial"}),
        json!({"reasoning_content":"thinking"}),
        json!({"tool_calls":[{"index":0,"id":"call","function":{"name":"read","arguments":"{"}}]}),
    ] {
        let failed = metered() + &delta(output, Value::Null) + &fault(json!(503));
        let fixture = Fixture::new(vec![(200, failed), (200, finish())]);
        let mut progress = Vec::new();
        let response = chat(fixture.url.clone())
            .complete(&Request::default(), &AtomicBool::new(false), &mut |p| {
                progress.push(p);
            })
            .unwrap();
        assert_eq!(response.message.text, "answer");
        assert_eq!(response.message.tool_calls.len(), 0);
        assert_eq!(response.usage, tokens());
        assert!(
            progress
                .iter()
                .any(|p| matches!(p, Progress::Retry { attempt: 2, .. }))
        );
        assert_eq!(fixture.finish().len(), 2);
    }
}

#[test]
fn symbolic_stream_errors_retry_after_partial_output() {
    for code in [
        "server_error",
        "internal_server_error",
        "rate_limit_exceeded",
        "overloaded_error",
    ] {
        let failed = delta(json!({"content":"discard"}), Value::Null) + &fault(json!(code));
        let fixture = Fixture::new(vec![(200, failed), (200, finish())]);
        let mut progress = Vec::new();
        let response = chat(fixture.url.clone())
            .complete(&Request::default(), &AtomicBool::new(false), &mut |p| {
                progress.push(p);
            })
            .unwrap();
        assert_eq!(response.message.text, "answer");
        assert!(matches!(progress[1], Progress::Retry { attempt: 2, .. }));
        let requests = fixture.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0], requests[1]);
    }
}

#[test]
fn upstream_metadata_keeps_useful_reason_without_credentials() {
    let body = event(
        json!({"error":{"code":403,"message":"Provider returned error","metadata":{"provider_name":"upstream","raw":"{\"error\":{\"message\":\"model unavailable for fixture-key\",\"type\":\"permission_error\"}}"}}}),
    );
    let (result, _, requests) = run(
        vec![(403, body.trim_start_matches("data: ").trim().into())],
        false,
    );
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains("model unavailable for [redacted]"),
        "{error}"
    );
    assert!(error.contains("upstream"), "{error}");
    assert!(error.contains("permission_error"), "{error}");
    assert!(!error.contains("fixture-key"));
    assert_eq!(requests.len(), 1);
}

#[test]
fn retry_callback_cancellation_preserves_usage_without_dispatch() {
    let failed = metered() + &delta(json!({"content":"partial"}), Value::Null) + &fault(json!(503));
    let fixture = Fixture::new(vec![(200, failed)]);
    let cancel = AtomicBool::new(false);
    let error = chat(fixture.url.clone())
        .complete(&Request::default(), &cancel, &mut |p| {
            if matches!(p, Progress::Retry { .. }) {
                cancel.store(true, Ordering::Release);
            }
        })
        .unwrap_err();
    assert!(matches!(error.cause(), Error::Cancelled));
    assert_eq!(error.usage(), tokens());
    assert_eq!(fixture.finish().len(), 1);
}

#[test]
fn single_attempt_preserves_each_partial_output_and_usage() {
    for (output, expected) in [
        (
            json!({"content":"text"}),
            vec![Progress::Text("text".into())],
        ),
        (json!({"refusal":"no"}), vec![Progress::Text("no".into())]),
        (
            json!({"reasoning":"hidden"}),
            vec![Progress::Thinking, Progress::Reasoning("hidden".into())],
        ),
        (
            json!({"reasoning_content":"detail"}),
            vec![Progress::Thinking, Progress::Reasoning("detail".into())],
        ),
        (
            json!({"tool_calls":[{"index":0,"id":"call","function":{"name":"read","arguments":"{"}}]}),
            vec![],
        ),
    ] {
        for code in [json!(503), json!("context_length_exceeded")] {
            let body = metered() + &delta(output.clone(), Value::Null) + &fault(code.clone());
            let (result, progress, requests) = run(vec![(200, body)], true);
            let error = result.unwrap_err();
            assert_eq!(requests.len(), 1);
            assert_eq!(progress, expected);
            assert_eq!(error.usage(), tokens());
            if code.is_string() {
                assert!(matches!(error.cause(), Error::Protocol(message)
                    if message == "chat completion failed after output: failed [redacted]"));
            } else {
                assert!(
                    matches!(error.cause(), Error::Provider { status: 0, code, message, .. }
                    if code == "503" && message == "failed [redacted]")
                );
            }
        }
    }
    let body = metered() + &delta(json!({"tool_calls":[{"index":128}]}), Value::Null);
    let (result, progress, requests) = run(vec![(200, body)], false);
    let error = result.unwrap_err();
    assert_eq!(requests.len(), 1);
    assert_eq!(error.usage(), tokens());
    assert_eq!(progress, vec![]);
    assert!(
        matches!(error.cause(), Error::Protocol(message) if message == "invalid chat tool index")
    );
}
/// A relayed stream can garble an event as easily as a direct one.
#[test]
fn an_unreadable_event_is_retried_and_counted_against_the_limit() {
    let damaged = || metered() + "data: not-json\n\n";
    let (result, _, requests) = run(vec![(200, damaged()), (200, finish())], false);
    assert_eq!(result.unwrap().stats.retries, 1);
    assert_eq!(requests.len(), 2);
    let (result, _, requests) = run(vec![(200, damaged()); 5], false);
    assert_eq!(requests.len(), 5);
    let error = result.unwrap_err();
    assert!(matches!(error.cause(), Error::Transport(_)), "{error:?}");
}
#[test]
fn terminal_errors_keep_cause_usage_and_default_wrapping() {
    for usage in [String::new(), metered()] {
        for (tail, kind) in [
            (String::new(), "transport"),
            (
                delta(json!({}), json!("length")) + "data: [DONE]\n\n",
                "protocol",
            ),
            (fault(json!("fixture-key")), "provider"),
            (fault(json!("context_length_exceeded")), "context"),
            (
                delta(
                    json!({"tool_calls":[{"index":0,"id":"c","function":{"name":"t","arguments":"[]"}}]}),
                    json!("tool_calls"),
                ) + "data: [DONE]\n\n",
                "protocol",
            ),
        ] {
            let (result, _, requests) = run(vec![(200, usage.clone() + &tail)], true);
            let error = result.unwrap_err();
            assert_eq!(requests.len(), 1);
            assert_eq!(
                error.usage(),
                if usage.is_empty() {
                    Usage::default()
                } else {
                    tokens()
                }
            );
            assert_eq!(matches!(error, Error::Partial { .. }), !usage.is_empty());
            assert!(
                match error.cause() {
                    Error::Transport(_) => kind == "transport",
                    Error::Protocol(_) => kind == "protocol",
                    Error::Provider { code, message, .. } =>
                        kind == "provider" && code == "[redacted]" && message == "failed [redacted]",
                    Error::ContextLimit(message) =>
                        kind == "context" && message == "failed [redacted]",
                    _ => false,
                },
                "{error:?}"
            );
        }
    }
    let (result, _, requests) = run(
        vec![(
            401,
            json!({"error":{"code":"fixture-key","message":"bad fixture-key"}}).to_string(),
        )],
        false,
    );
    let error = result.unwrap_err();
    assert_eq!(requests.len(), 1);
    assert!(
        matches!(error, Error::Provider { status: 401, code, message, .. }
        if code == "[redacted]" && message == "bad [redacted]; check the API key in provider settings")
    );
}
#[test]
fn one_callback_is_reborrowed_after_failure_success_and_retry() {
    let fixture = Fixture::new(vec![
        (200, delta(json!({"reasoning":"first"}), Value::Null)),
        (200, finish()),
        (503, "{}".into()),
        (
            200,
            delta(
                json!({"reasoning_content":"next","content":"last"}),
                json!("stop"),
            ) + "data: [DONE]\n\n",
        ),
    ]);
    let provider = chat(fixture.url.clone());
    let mut progress = Vec::new();
    let mut callback = |p| progress.push(p);
    let first = provider.complete(
        &Request {
            single_attempt: true,
            ..Request::default()
        },
        &AtomicBool::new(false),
        &mut callback,
    );
    let second = provider.complete(&Request::default(), &AtomicBool::new(false), &mut callback);
    let third = provider.complete(&Request::default(), &AtomicBool::new(false), &mut callback);
    let requests = fixture.finish();
    assert!(first.is_err());
    assert_eq!(second.unwrap().message.text, "answer");
    assert_eq!(third.unwrap().stats.retries, 1);
    assert_eq!(requests.len(), 4);
    assert!(
        progress
            .iter()
            .any(|p| matches!(p, Progress::Retry { attempt: 2, .. }))
    );
    progress.retain(|p| !matches!(p, Progress::Retry { .. }));
    assert_eq!(
        progress,
        vec![
            Progress::Thinking,
            Progress::Reasoning("first".into()),
            Progress::Text("answer".into()),
            Progress::Thinking,
            Progress::Reasoning("next".into()),
            Progress::Text("last".into())
        ]
    );
}
#[test]
fn cancellation_before_dispatch_does_not_read_key_or_send_request() {
    let fixture = Fixture::new(vec![]);
    let provider = chat::Chat::new(chat::Config::new(
        "fixture".into(),
        "m".into(),
        fixture.url.clone(),
        Arc::new(|| panic!("cancelled preflight read credentials")),
    ))
    .unwrap();
    let result = provider.complete(&Request::default(), &AtomicBool::new(true), &mut |_| {});
    assert_eq!(fixture.finish(), Vec::<Vec<u8>>::new());
    assert!(matches!(result, Err(Error::Cancelled)));
}
#[test]
fn callback_cancellation_during_incomplete_sse_retains_usage() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = format!("http://{}/chat", listener.local_addr().unwrap());
    let (release, wait) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(5);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(e) => panic!("fixture accept: {e}"),
            }
        };
        let request = read_request(&mut stream);
        let body = metered() + &delta(json!({"content":"cancel here"}), Value::Null);
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len() + 1).unwrap();
        stream.flush().unwrap();
        // keep the incomplete body open until the caller has observed cancellation.
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        request
    });
    let provider = chat(address);
    let cancel = AtomicBool::new(false);
    let mut progress = Vec::new();
    let result = provider.complete(&Request::default(), &cancel, &mut |p| {
        progress.push(p);
        cancel.store(true, Ordering::Release);
    });
    release.send(()).unwrap();
    worker.join().unwrap();
    let error = result.unwrap_err();
    assert_eq!(error.usage(), tokens());
    assert!(matches!(error, Error::Partial { .. }));
    assert!(matches!(error.cause(), Error::Cancelled));
    assert_eq!(progress, vec![Progress::Text("cancel here".into())]);
}
#[test]
fn cancellation_of_an_already_pending_retry_wait_is_bare() {
    let runtime = crate::runtime().unwrap();
    runtime.block_on(async {
        let cancel = AtomicBool::new(false);
        let mut wait = Box::pin(crate::wait_retry(Duration::from_secs(10), &cancel));
        assert!(futures_util::poll!(&mut wait).is_pending());
        cancel.store(true, Ordering::Release);
        assert!(matches!(wait.await, Err(Error::Cancelled)));
    });
}

#[test]
fn wrong_content_type_does_not_finalize_or_retry() {
    let fixture = Fixture::with_content_type(vec![(200, finish())], "application/json");
    let provider = chat(fixture.url.clone());
    let mut progress = Vec::new();
    let result = provider.complete(&Request::default(), &AtomicBool::new(false), &mut |p| {
        progress.push(p);
    });
    assert_eq!(fixture.finish().len(), 1);
    assert_eq!(progress, vec![]);
    assert!(
        matches!(result, Err(Error::Protocol(message)) if message == "chat provider did not return an event stream")
    );
}
