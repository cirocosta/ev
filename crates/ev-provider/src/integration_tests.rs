use super::*;

mod calls;
mod chat_handoff;
mod codex_retry_after;
mod codex_routing;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::atomic::AtomicUsize,
};

fn read_request(stream: &mut TcpStream) -> Vec<u8> {
    // accepted sockets can inherit the listener's nonblocking mode on macOS.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut byte = [0];
    while !bytes.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&bytes);
    let size = head
        .lines()
        .find_map(|l| {
            l.split_once(':')
                .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, s)| s.trim().parse::<usize>().ok())
        })
        .unwrap_or_default();
    let start = bytes.len();
    bytes.resize(start + size, 0);
    stream.read_exact(&mut bytes[start..]).unwrap();
    bytes
}
fn reply(stream: &mut TcpStream, status: u16, body: &str) {
    reply_with_headers(stream, status, "", body);
}
fn reply_with_headers(stream: &mut TcpStream, status: u16, headers: &str, body: &str) {
    write!(stream,"HTTP/1.1 {status} fixture\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",body.len()).unwrap();
}
type CapturedRequests = (
    String,
    std::thread::JoinHandle<Vec<Vec<u8>>>,
    Arc<AtomicUsize>,
);
fn server(responses: Vec<(u16, String)>) -> CapturedRequests {
    server_with_headers(
        responses
            .into_iter()
            .map(|(status, body)| (status, "", body))
            .collect(),
    )
}
fn server_with_headers(responses: Vec<(u16, &'static str, String)>) -> CapturedRequests {
    server_before_reply(responses, |_| {})
}
fn server_before_reply(
    responses: Vec<(u16, &'static str, String)>,
    mut before_reply: impl FnMut(usize) + Send + 'static,
) -> CapturedRequests {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let count = Arc::new(AtomicUsize::new(0));
    let server_count = Arc::clone(&count);
    let handle = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for (index, (status, headers, body)) in responses.into_iter().enumerate() {
            let start = Instant::now();
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        requests.push(read_request(&mut stream));
                        server_count.fetch_add(1, Ordering::Release);
                        before_reply(index);
                        reply_with_headers(&mut stream, status, headers, &body);
                        break;
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && start.elapsed() < Duration::from_secs(3) =>
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => return requests,
                }
            }
        }
        requests
    });
    (address, handle, count)
}
fn start_codex_compression_test() -> std::sync::MutexGuard<'static, ()> {
    static COMPRESSION_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = crate::lock(&COMPRESSION_TEST);
    codex::allow_compression();
    guard
}
fn chat(url: String) -> chat::Chat {
    chat::Chat::new(chat::Config::new(
        "fixture".into(),
        "m".into(),
        url,
        Arc::new(|| Ok("fixture-key".into())),
    ))
    .unwrap()
}
#[allow(clippy::needless_pass_by_value)] // fixture values are consumed at each call site.
fn event(value: Value) -> String {
    format!("data: {value}\n\n")
}
fn finish() -> String {
    event(json!({"choices":[{"index":0,"delta":{"content":"answer"},"finish_reason":"stop"}]}))
        + "data: [DONE]\n\n"
}
#[test]
fn router_defaults_to_smart_and_preserves_explicit_selections() {
    let temp = tempfile::tempdir().unwrap();
    let factory = Factory {
        home: temp.path().into(),
        codex_home: temp.path().join("codex"),
        version: String::new(),
        environment: BTreeMap::from([("AI_MODEL_ROUTER_KEY".into(), "fixture-key".into())]),
    };
    let store = factory.store();
    let (mut config, revision) = store.config().unwrap();
    config
        .connections
        .iter_mut()
        .find(|c| c.adapter == "router")
        .unwrap()
        .models
        .clear();
    store.save(&revision, config).unwrap();
    assert_eq!(
        factory
            .provider("ai-model-router", "", "low")
            .unwrap()
            .model(),
        "Smart"
    );
    for model in ["Smart", "Fast", "Heavy", "deepseek-ai/DeepSeek-V4.1-Flash"] {
        assert_eq!(
            factory
                .provider("ai-model-router", model, "low")
                .unwrap()
                .model(),
            model
        );
    }
    let (mut config, revision) = store.config().unwrap();
    config
        .connections
        .iter_mut()
        .find(|c| c.adapter == "router")
        .unwrap()
        .models = vec!["Fast".into()];
    store.save(&revision, config).unwrap();
    assert_eq!(
        factory
            .provider("ai-model-router", "", "low")
            .unwrap()
            .model(),
        "Fast"
    );
}

#[test]
fn router_tier_names_reach_the_chat_endpoint_verbatim() {
    let (address, handle, _) = server(vec![(200, finish()), (200, finish()), (200, finish())]);
    for model in ["Smart", "Fast", "Heavy"] {
        let provider = chat::Chat::new(chat::Config::new(
            "ai-model-router".into(),
            model.into(),
            address.clone(),
            Arc::new(|| Ok("fixture-key".into())),
        ))
        .unwrap();
        let response = provider
            .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
            .unwrap();
        assert_eq!(response.message.text, "answer");
    }
    let requests = handle.join().unwrap();
    assert_eq!(requests.len(), 3);
    for (request, model) in requests.iter().zip(["Smart", "Fast", "Heavy"]) {
        let request = String::from_utf8_lossy(request);
        let (_, body) = request.split_once("\r\n\r\n").unwrap();
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["model"], model);
        assert!(body.get("reasoning_effort").is_none());
    }
}

#[test]
fn an_endpoint_that_refuses_breakpoints_gets_requests_without_them() {
    let (address, handle, count) = server(vec![
        (
            400,
            "{\"error\":{\"message\":\"messages.0.content.0.cache_control: Extra inputs are not permitted\"}}".into(),
        ),
        (200, finish()),
        (200, finish()),
    ]);
    let mut config = chat::Config::new(
        "router".into(),
        "claude-sonnet-5".into(),
        address,
        Arc::new(|| Ok("fixture-key".into())),
    );
    config.cache_control = true;
    let request = Request {
        instructions: "system".into(),
        messages: vec![Arc::new(Message {
            role: "user".into(),
            text: "hello".into(),
            ..Message::default()
        })],
        ..Request::default()
    };
    for _ in 0..2 {
        let provider = chat::Chat::new(config.clone()).unwrap();
        let response = provider
            .complete(&request, &AtomicBool::new(false), &mut |_| {})
            .unwrap();
        assert_eq!(response.message.text, "answer");
        // the call that met the refusal was answered without them too.
        assert_eq!(
            response.stats.cache.map(|cache| cache.breakpoints),
            Some(Breakpoints::Refused)
        );
    }
    assert_eq!(count.load(Ordering::Acquire), 3);
    let requests: Vec<_> = handle
        .join()
        .unwrap()
        .iter()
        .map(|r| String::from_utf8_lossy(r).into_owned())
        .collect();
    assert!(requests[0].contains("cache_control"));
    // the refusal holds for the endpoint, also for the next provider.
    assert!(!requests[1].contains("cache_control"));
    assert!(!requests[2].contains("cache_control"));
}
#[test]
fn a_reasoning_alias_does_not_supply_the_requested_field() {
    let reason = "reasoning_content is missing in assistant tool call message";
    let (address, handle, _) = server(vec![
        (422, json!({"error":{"message":reason}}).to_string()),
        (200, finish()),
    ]);
    let config = chat::Config::new(
        "chat".into(),
        "thinks".into(),
        address,
        Arc::new(|| Ok("key".into())),
    );
    let request = Request {
        messages: vec![Arc::new(Message {
            role: "assistant".into(),
            tool_calls: vec![crate::ToolCall {
                id: "a".into(),
                name: "read".into(),
                arguments: json!({}),
            }],
            replay: Some(Replay {
                provider: "chat".into(),
                model: "thinks".into(),
                items: vec![json!({"reasoning":"why","reasoning_content":""})],
                ..Replay::default()
            }),
            ..Message::default()
        })],
        ..Request::default()
    };
    let chat = chat::Chat::new(config).unwrap();
    chat.complete(&request, &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    let requests = handle.join().unwrap();
    let last = String::from_utf8_lossy(&requests[1]);
    let body: Value = serde_json::from_str(last.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["messages"][0]["reasoning"], "why");
    assert_eq!(body["messages"][0]["reasoning_content"], " ");
}
#[test]
fn a_missing_reasoning_error_does_not_resend_an_unchanged_request() {
    let refusal = json!({"error":{"message":"reasoning_content is missing"}});
    let (address, handle, _) = server(vec![(400, refusal.to_string()), (200, finish())]);
    let chat = chat::Chat::new(chat::Config::new(
        "chat".into(),
        "thinks".into(),
        address,
        Arc::new(|| Ok("key".into())),
    ))
    .unwrap();
    let cancel = AtomicBool::new(false);
    let request = Request::default();
    assert!(chat.complete(&request, &cancel, &mut |_| {}).is_err());
    chat.complete(&request, &cancel, &mut |_| {}).unwrap();
    assert_eq!(handle.join().unwrap().len(), 2);
}
#[test]
fn only_an_accepted_reasoning_fallback_is_remembered() {
    let refusal = |message: &str| (422, json!({"error":{"message":message}}).to_string());
    let missing = "reasoning_content is missing in assistant tool call message";
    let unsupported = "property 'reasoning_content' is unsupported; tool_call_id is missing";
    for first in [missing, unsupported] {
        let mut answers = vec![refusal(first)];
        if first == missing {
            answers.push(refusal(unsupported));
        }
        answers.push((200, finish()));
        let (address, handle, _) = server(answers);
        let config = chat::Config::new(
            "chat".into(),
            "thinks".into(),
            address,
            Arc::new(|| Ok("key".into())),
        );
        let request = Request {
            messages: vec![Arc::new(Message {
                role: "assistant".into(),
                text: "prior".into(),
                ..Message::default()
            })],
            ..Request::default()
        };
        let chat = chat::Chat::new(config.clone()).unwrap();
        let cancel = AtomicBool::new(false);
        assert!(chat.complete(&request, &cancel, &mut |_| {}).is_err());
        let next = chat::Chat::new(config).unwrap();
        next.complete(&request, &cancel, &mut |_| {}).unwrap();
        let requests = handle.join().unwrap();
        let last = String::from_utf8_lossy(requests.last().unwrap());
        assert!(!last.contains("reasoning_content"), "{first}: {last}");
        assert!(
            chat.body(&request).unwrap()["messages"][0]
                .get("reasoning_content")
                .is_none()
        );
    }
}
#[test]
fn a_thinking_model_gets_a_blank_where_a_message_has_no_reasoning() {
    let refusal = |message: &str| (400, json!({"error":{"message":message}}).to_string());
    for (message, filled) in [
        (
            "The `reasoning_content` in the thinking mode must be passed back to the API.",
            true,
        ),
        (
            "thinking is enabled but reasoning_content is missing in assistant tool call message at index 2",
            true,
        ),
        // one that does not know the field must not get more of it.
        ("property 'reasoning_content' is unsupported", false),
    ] {
        let mut answers = vec![refusal(message)];
        if filled {
            answers.extend([(200, finish()), (200, finish())]);
        }
        let (address, handle, _) = server(answers);
        let model = "thinks";
        let config = chat::Config::new(
            "chat".into(),
            model.into(),
            address,
            Arc::new(|| Ok("fixture-key".into())),
        );
        let said = |model: &str, text: &str| {
            let replay = Replay {
                provider: "chat".into(),
                model: model.into(),
                items: vec![json!({"reasoning":"","reasoning_content":"because"})],
                ..Replay::default()
            };
            Arc::new(Message {
                role: "assistant".into(),
                text: text.into(),
                replay: Some(replay),
                ..Message::default()
            })
        };
        let request = Request {
            messages: vec![said("other", "earlier"), said(model, "own")],
            ..Request::default()
        };
        // the second provider knows from the start.
        for _ in 0..if filled { 2 } else { 1 } {
            let provider = chat::Chat::new(config.clone()).unwrap();
            let answer = provider.complete(&request, &AtomicBool::new(false), &mut |_| {});
            assert_eq!(answer.is_ok(), filled, "{message}");
        }
        let reasoning: Vec<_> = handle
            .join()
            .unwrap()
            .iter()
            .map(|request| {
                let request = String::from_utf8_lossy(request).into_owned();
                let body: Value =
                    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                [0, 1].map(|index| body["messages"][index]["reasoning_content"].clone())
            })
            .collect();
        assert_eq!(reasoning[0], [Value::Null, json!("because")]);
        for sent in &reasoning[1..] {
            assert_eq!(sent, &[json!(" "), json!("because")]);
        }
    }
}
/// A conversation in letters: a user, a model that answers or calls a tool,
/// and the tool.
fn conversation(speakers: &str) -> Request {
    let message = |speaker| {
        let mut message = Message {
            role: match speaker {
                'U' => "user",
                'T' => "tool",
                _ => "assistant",
            }
            .into(),
            ..Message::default()
        };
        match speaker {
            'T' => message.tool_call_id = "call".into(),
            'C' => message.tool_calls.push(ToolCall {
                id: "call".into(),
                name: "shell".into(),
                arguments: json!({"command":"ls"}),
            }),
            _ => message.text = "said".into(),
        }
        Arc::new(message)
    };
    Request {
        instructions: "be brief".into(),
        messages: speakers.chars().map(message).collect(),
        ..Request::default()
    }
}
#[test]
fn an_endpoint_that_refuses_the_order_of_messages_gets_them_in_turns() {
    for (status, message, turns) in [
        (400, "Unexpected role 'user' after role 'tool'", true),
        (
            500,
            "conversation roles must alternate user and assistant",
            true,
        ),
        (400, "Unexpected role 'developer'", false),
    ] {
        let mut answers = vec![(status, json!({"message":message}).to_string())];
        if turns {
            answers.extend([(200, finish()), (200, finish())]);
        }
        let (address, handle, _) = server(answers);
        let config = chat::Config::new(
            "chat".into(),
            "strict".into(),
            address,
            Arc::new(|| Ok("fixture-key".into())),
        );
        // the second provider knows from the start.
        for _ in 0..if turns { 2 } else { 1 } {
            let provider = chat::Chat::new(config.clone()).unwrap();
            let request = conversation("AUUCTUAU");
            let answer = provider.complete(&request, &AtomicBool::new(false), &mut |_| {});
            assert_eq!(answer.is_ok(), turns, "{message}");
        }
        // in lower case, what the provider put between two messages.
        let sent = handle.join().unwrap().into_iter().map(|request| {
            let request = String::from_utf8(request).unwrap();
            let body: Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let messages = body["messages"].as_array().unwrap().iter().skip(1);
            let letter = |message: &Value| match (message["role"].as_str(), &message["content"]) {
                (Some("user"), text) if text == "said" => 'U',
                (Some("user"), _) => 'u',
                (Some("tool"), _) => 'T',
                (_, text) if text == "said" => 'A',
                (_, text) if text.is_null() => 'C',
                _ => 'a',
            };
            messages.map(letter).collect::<String>()
        });
        let expected = ["AUUCTUAU", "uAUaUCTaUAU", "uAUaUCTaUAU"];
        assert_eq!(
            sent.collect::<Vec<_>>(),
            expected[..if turns { 3 } else { 1 }]
        );
    }
}
#[test]
fn a_message_added_for_the_turns_has_the_reasoning_an_endpoint_asks_for() {
    let refused = |message: &str| (400, json!({"message":message}).to_string());
    let (address, handle, _) = server(vec![
        refused("The reasoning_content in the thinking mode must be passed back to the API."),
        refused("Unexpected role 'user' after role 'tool'"),
        (200, finish()),
    ]);
    chat(address)
        .complete(&conversation("UCTU"), &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    let last = String::from_utf8(handle.join().unwrap().pop().unwrap()).unwrap();
    let body: Value = serde_json::from_str(last.split_once("\r\n\r\n").unwrap().1).unwrap();
    let messages = body["messages"].as_array().unwrap();
    let added = messages.iter().filter(|m| m["role"] == "assistant");
    assert_eq!(added.clone().count(), 2);
    for message in added {
        assert_eq!(message["reasoning_content"], " ", "{message}");
    }
}
#[test]
fn an_endpoint_that_refuses_the_ids_of_earlier_calls_gets_short_ones() {
    let refusal = "Tool call id was call but must be a-z, A-Z, 0-9, with a length of 9.";
    let (address, handle, _) = server(vec![
        (400, json!({"message":refusal}).to_string()),
        (200, finish()),
    ]);
    let config = chat::Config::new(
        "chat".into(),
        "strict".into(),
        address,
        Arc::new(|| Ok("fixture-key".into())),
    );
    let mut request = conversation("UCTCT");
    for message in &mut request.messages[3..] {
        // one of the endpoint's own stays as it is.
        let message = Arc::make_mut(message);
        for id in message.tool_calls.iter_mut().map(|call| &mut call.id) {
            *id = "D681PevKs".into();
        }
        if message.role == "tool" {
            message.tool_call_id = "D681PevKs".into();
        }
    }
    let provider = chat::Chat::new(config).unwrap();
    provider
        .complete(&request, &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    let sent: Vec<[String; 4]> = handle
        .join()
        .unwrap()
        .into_iter()
        .map(|request| {
            let request = String::from_utf8(request).unwrap();
            let body: Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let id = |index: usize, path: &str| {
                let message = &body["messages"][index];
                message.pointer(path).unwrap().as_str().unwrap().to_owned()
            };
            [
                id(2, "/tool_calls/0/id"),
                id(3, "/tool_call_id"),
                id(4, "/tool_calls/0/id"),
                id(5, "/tool_call_id"),
            ]
        })
        .collect();
    assert_eq!(sent[0], ["call", "call", "D681PevKs", "D681PevKs"]);
    let [call, result, own @ ..] = &sent[1];
    assert_eq!(call, result);
    assert!(call.len() == 9 && call.bytes().all(|byte| byte.is_ascii_alphanumeric()));
    assert!(own.iter().all(|id| id == "D681PevKs"));
}
#[test]
fn an_endpoint_that_refuses_the_newer_limit_gets_the_older_one() {
    let unknown = json!({"object":"error","type":"invalid_request_error","raw_status_code":422,"message":{"detail":[{
        "type":"extra_forbidden","loc":["body","max_completion_tokens"],"msg":"Extra inputs are not permitted","input":4096
    }]}});
    let high = json!({"error":{"message":"max_completion_tokens is too large: 4096"}});
    for (status, refusal, renamed) in [(422, unknown, true), (400, high, false)] {
        let mut answers = vec![(status, refusal.to_string())];
        if renamed {
            answers.push((200, finish()));
        }
        let (address, handle, _) = server(answers);
        let config = chat::Config::new(
            "chat".into(),
            "strict".into(),
            address,
            Arc::new(|| Ok("fixture-key".into())),
        );
        let request = Request {
            max_output_tokens: Some(4096),
            ..conversation("U")
        };
        let provider = chat::Chat::new(config).unwrap();
        let answer = provider.complete(&request, &AtomicBool::new(false), &mut |_| {});
        assert_eq!(answer.is_ok(), renamed);
        let limits = handle.join().unwrap().into_iter().map(|request| {
            let request = String::from_utf8(request).unwrap();
            let body: Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            ["max_completion_tokens", "max_tokens"].map(|name| body[name].as_u64())
        });
        let expected = [[Some(4096), None], [None, Some(4096)]];
        assert_eq!(
            limits.collect::<Vec<_>>(),
            expected[..if renamed { 2 } else { 1 }]
        );
    }
}
#[test]
fn a_refused_field_is_named() {
    let refusal = json!({"object":"error","message":{"detail":[{
        "type":"extra_forbidden","loc":["body","top_k"],"msg":"Extra inputs are not permitted","input":"private"
    }]}});
    let (address, handle, _) = server(vec![(422, refusal.to_string())]);
    let config = chat::Config::new(
        "chat".into(),
        "strict".into(),
        address,
        Arc::new(|| Ok("fixture-key".into())),
    );
    let provider = chat::Chat::new(config).unwrap();
    let error = provider
        .complete(&conversation("U"), &AtomicBool::new(false), &mut |_| {})
        .unwrap_err()
        .to_string();
    handle.join().unwrap();
    assert!(error.contains(r#""loc":["body","top_k"]"#), "{error}");
    assert!(!error.contains("private"), "{error}");
}
#[test]
fn a_call_reports_how_it_marked_breakpoints_and_the_images_it_left_out() {
    let (address, handle, _) = server(vec![(200, finish()), (200, finish())]);
    let mut config = chat::Config::new(
        "router".into(),
        "claude-sonnet-5".into(),
        address,
        Arc::new(|| Ok("fixture-key".into())),
    );
    let request = Request {
        messages: vec![Arc::new(Message {
            role: "user".into(),
            text: "look".into(),
            attachments: (0..12)
                .map(|index| Attachment {
                    r#ref: index.to_string(),
                    name: format!("image{index}"),
                    mime: "image/png".into(),
                    size: 1,
                    ..Attachment::default()
                })
                .collect(),
            ..Message::default()
        })],
        blobs: Some(Arc::new(|_: &str| Ok(vec![1]))),
        ..Request::default()
    };
    for (cache_control, vision, expected) in [
        (false, None, (Breakpoints::Unmarked, 4)),
        // a model without image input: every image is a note of its own.
        (true, Some(false), (Breakpoints::Marked, 0)),
    ] {
        config.cache_control = cache_control;
        config.vision = vision;
        let response = chat::Chat::new(config.clone())
            .unwrap()
            .complete(&request, &AtomicBool::new(false), &mut |_| {})
            .unwrap();
        let cache = response.stats.cache.unwrap();
        assert_eq!((cache.breakpoints, cache.images_left_out), expected);
    }
    let requests = handle.join().unwrap();
    let notes = |request: &[u8]| {
        String::from_utf8_lossy(request)
            .matches("is left out of this request")
            .count()
    };
    assert_eq!((notes(&requests[0]), notes(&requests[1])), (4, 0));
}
#[test]
fn actual_http_stream_retries_report_status() {
    let (address, handle, count) = server(vec![
        (503, "{\"error\":{\"message\":\"busy\"}}".into()),
        (200, finish()),
    ]);
    let provider = chat(address);
    let mut progress = Vec::new();
    let response = provider
        .complete(&Request::default(), &AtomicBool::new(false), &mut |p| {
            progress.push(p);
        })
        .unwrap();
    assert_eq!(response.message.text, "answer");
    assert_eq!(response.stats.retries, 1);
    assert_eq!(count.load(Ordering::Acquire), 2);
    let requests = handle.join().unwrap();
    assert!(String::from_utf8_lossy(&requests[0]).contains("Bearer fixture-key"));
    assert!(matches!(progress[0], Progress::Retry { attempt: 2, .. }));
    assert_eq!(progress[1], Progress::Text("answer".into()));
}
#[test]
fn truncated_reasoning_stream_recovers_on_another_request() {
    let body = event(
        json!({"choices":[{"index":0,"delta":{"reasoning":"started"},"finish_reason":null}]}),
    );
    let (address, handle, count) = server(vec![(200, body), (200, finish())]);
    let provider = chat(address);
    let response = provider
        .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    assert_eq!(response.message.text, "answer");
    assert_eq!(count.load(Ordering::Acquire), 2);
    handle.join().unwrap();
}
/// The endpoint never ends its answer: only ev's limit can, by closing the
/// connection. The endpoint then waits for a retry, which must not come.
#[test]
fn a_stream_past_its_event_limit_ends_the_call() {
    const LIMIT: usize = 1 << 18;
    const DEADLINE: Duration = Duration::from_secs(20);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/chat", listener.local_addr().unwrap());
    let (returned, call_returned) = std::sync::mpsc::channel();
    let (closed, outcome) = std::sync::mpsc::channel();
    let endpoint = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        stream.set_write_timeout(Some(DEADLINE)).unwrap();
        let batch = event(json!({"choices":[{"index":0,"delta":{"content":"a"}}]})).repeat(1024);
        let head =
            "HTTP/1.1 200 fixture\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
        // far more than ev may read, so a missing limit ends the test too.
        let ended = stream.write_all(head.as_bytes()).and_then(|()| {
            (0..8 * LIMIT / 1024).try_for_each(|_| stream.write_all(batch.as_bytes()))
        });
        listener.set_nonblocking(true).unwrap();
        let waited = call_returned.recv_timeout(DEADLINE);
        let retry = listener.accept().map(drop).map_err(|error| error.kind());
        closed
            .send((ended.map_err(|e| e.kind()), waited, retry))
            .unwrap();
    });
    let mut tokens = 0;
    let result = chat(url).complete(
        &Request::default(),
        &AtomicBool::new(false),
        &mut |progress| match progress {
            Progress::Text(_) => tokens += 1,
            other => panic!("unexpected {other:?}"),
        },
    );
    returned.send(()).unwrap();
    assert!(
        matches!(&result, Err(Error::Protocol(message)) if message == "chat stream exceeds limit"),
        "{result:?}"
    );
    assert_eq!(tokens, LIMIT);
    let (ended, waited, retry) = outcome.recv_timeout(2 * DEADLINE).unwrap();
    assert!(
        matches!(
            ended,
            Err(std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset)
        ),
        "{ended:?}"
    );
    assert_eq!(waited, Ok(()));
    assert_eq!(retry, Err(std::io::ErrorKind::WouldBlock));
    // the outcome was its last act, so this can't wait on the network.
    endpoint.join().unwrap();
}
#[test]
fn cancellation_aborts_http_response_wait() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/chat", listener.local_addr().unwrap());
    let flag = Arc::new(AtomicBool::new(false));
    let set = Arc::clone(&flag);
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        set.store(true, Ordering::Release);
        let mut byte = [0];
        stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let _ = stream.read(&mut byte);
    });
    let provider = chat(address);
    let start = Instant::now();
    assert!(matches!(
        provider.complete(&Request::default(), &flag, &mut |_| {}),
        Err(Error::Cancelled)
    ));
    assert!(start.elapsed() < Duration::from_secs(1));
    handle.join().unwrap();
}
/// A question, an answer with its reasoning and an image, each naming `secret`.
fn ask(secret: &str) -> Request {
    let text = |role: &str, text: String| Message {
        role: role.into(),
        text,
        ..Message::default()
    };
    let image = crate::Attachment {
        r#ref: "0".repeat(64),
        name: format!("{secret}-image"),
        mime: "image/png".into(),
        size: 1,
        ..crate::Attachment::default()
    };
    let pixels = format!("{secret}-pixels").into_bytes();
    Request {
        instructions: format!("{secret}-instructions"),
        messages: [
            text("user", format!("{secret}-question")),
            Message {
                replay: Some(ev_protocol::model::Replay {
                    provider: "fixture".into(),
                    model: "m".into(),
                    items: vec![json!({"reasoning":format!("{secret}-reasoning")})],
                    ..Default::default()
                }),
                ..text("assistant", format!("{secret}-answer"))
            },
            Message {
                attachments: vec![image],
                ..text("user", format!("{secret}-caption"))
            },
        ]
        .map(Arc::new)
        .into(),
        blobs: Some(Arc::new(move |_: &str| Ok(pixels.clone()))),
        ..Request::default()
    }
}
/// What a chat provider keeps of its messages never reaches a request that
/// lacks them, also after a call failed, and goes with the provider.
#[test]
fn a_chat_provider_sends_and_keeps_only_the_messages_it_is_given() {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/chat", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        [400, 0, 200, 200].map(|status| {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            match status {
                // the caller cancels while it waits, and hangs up.
                0 => {
                    flag.store(true, Ordering::Release);
                    let _ = stream.read(&mut [0]);
                }
                200 => reply(&mut stream, status, &finish()),
                _ => reply(&mut stream, status, "{\"error\":{\"message\":\"no\"}}"),
            }
            request
        })
    });
    let mut config = chat::Config::new(
        "fixture".into(),
        "m".into(),
        address,
        Arc::new(|| Ok("fixture-key".into())),
    );
    config.vision = Some(true);
    let provider = chat::Chat::new(config.clone()).unwrap();
    let call = |request: &Request| provider.complete(request, &cancel, &mut |_| {});
    let [refused, cancelled, unrelated] = ["refused", "cancelled", "unrelated"].map(ask);
    assert!(call(&refused).is_err());
    assert!(matches!(call(&cancelled), Err(Error::Cancelled)));
    // a request that fails before it is sent.
    cancel.store(false, Ordering::Release);
    let mut invalid = ask("invalid");
    invalid.max_output_tokens = Some(0);
    assert!(call(&invalid).is_err());
    call(&unrelated).unwrap();
    // fewer messages than the call before, one of them the same.
    let mut fewer = unrelated.clone();
    fewer.messages.truncate(1);
    call(&fewer).unwrap();

    let sent = handle.join().unwrap();
    let body = |index: usize| {
        let request: &Vec<u8> = &sent[index];
        let start = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        String::from_utf8(request[start..].to_vec()).unwrap()
    };
    for (index, request) in [&refused, &cancelled, &unrelated, &fewer]
        .into_iter()
        .enumerate()
    {
        let own = request.instructions.split('-').next().unwrap();
        for secret in ["refused", "cancelled", "invalid", "unrelated"] {
            let found = body(index).matches(&format!("{secret}-")).count();
            assert_eq!(found > 0, secret == own, "{secret} in request {index}");
        }
        // a provider that has sent nothing yet.
        let first = chat::Chat::new(config.clone())
            .unwrap()
            .encode(request, false)
            .unwrap();
        assert_eq!(body(index).as_bytes(), first);
    }
    // of the last call it holds the messages, and of the others nothing.
    let held = |request: &Request| request.messages.iter().map(Arc::strong_count).max();
    for request in [refused, cancelled, invalid] {
        assert_eq!(held(&request), Some(1));
    }
    drop(unrelated);
    assert_eq!(held(&fewer), Some(2));
    drop(provider);
    assert_eq!(held(&fewer), Some(1));
}
/// A status whose body ends early still decides the error, without a retry.
#[test]
fn a_refusal_with_a_cut_body_keeps_its_status() {
    let temp = tempfile::tempdir().unwrap();
    for codex in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut accepted = 0;
            let start = Instant::now();
            // stay open past the first answer to catch a retry.
            while start.elapsed() < Duration::from_secs(2) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        accepted += 1;
                        read_request(&mut stream);
                        stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n{}").unwrap();
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            accepted
        });
        let cancel = AtomicBool::new(false);
        let error = if codex {
            codex_fixture(&temp, &format!("http://{address}/responses")).complete(
                &Request::default(),
                &cancel,
                &mut |_| {},
            )
        } else {
            chat(format!("http://{address}/v1/chat/completions")).complete(
                &Request::default(),
                &cancel,
                &mut |_| {},
            )
        }
        .unwrap_err();
        // codex turns a refused login into its login diagnostic.
        assert!(
            if codex {
                matches!(error.cause(), Error::Credentials(m) if m.contains("codex login"))
            } else {
                matches!(error.cause(), Error::Provider { status: 401, .. })
            },
            "{error:?}"
        );
        assert_eq!(handle.join().unwrap(), 1);
    }
}
#[test]
fn credential_echo_is_masked_in_provider_errors() {
    let (address, handle, _) = server(vec![(
        401,
        "{\"error\":{\"message\":\"bad fixture-key\"}}".into(),
    )]);
    let provider = chat(address);
    let error = provider
        .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap_err()
        .to_string();
    assert!(!error.contains("fixture-key"));
    assert!(error.contains("[redacted]"));
    handle.join().unwrap();
}
#[test]
fn codex_cli_login_is_read_only_and_full_output_replays() {
    let temp = tempfile::tempdir().unwrap();
    let token=format!("a.{}.c",URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"exp":chrono::Utc::now().timestamp()+3600,"https://api.openai.com/auth":{"chatgpt_account_id":"account"}})).unwrap()));
    let auth=serde_json::to_vec(&json!({"tokens":{"access_token":token,"account_id":"account","refresh_token":"never-rotate"}})).unwrap();
    auth::replace(&temp.path().join("auth.json"), &auth).unwrap();
    let body = event(
        json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"done"}]}],"usage":{"input_tokens":12,"output_tokens":2}}}),
    );
    let (address, handle, _) = server(vec![(200, body)]);
    let provider = codex::Codex::new(codex::Config {
        model: "m".into(),
        effort: "high".into(),
        home: temp.path().join("ev"),
        codex_home: temp.path().to_path_buf(),
        version: "fixture".into(),
    })
    .unwrap()
    .with_test_endpoint(&address)
    .unwrap();
    let response = provider
        .complete(
            &Request {
                session: "s".into(),
                ..Request::default()
            },
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(response.message.text, "done");
    assert_eq!(response.message.phase, "final_answer");
    assert_eq!(response.message.replay.unwrap().provider, "codex-output");
    assert_eq!(fs::read(temp.path().join("auth.json")).unwrap(), auth);
    handle.join().unwrap();
}

#[test]
fn provider_request_bytes_keep_the_same_key_order() {
    let temp = tempfile::tempdir().unwrap();
    let codex = codex::Codex::new(codex_config(&temp, "m", "")).unwrap();
    let chat = chat("https://example.com".into());
    let request = Request {
        session: "s".into(),
        instructions: "ok".into(),
        messages: vec![Arc::new(Message {
            role: "user".into(),
            text: "hi\n".into(),
            ..Message::default()
        })],
        ..Request::default()
    };
    // independent of the JSON map used by both the fresh and cached paths.
    let expected = concat!(
        r#"{"include":["reasoning.encrypted_content"],"input":["#,
        r#"{"content":[{"text":"hi\n","type":"input_text"}],"role":"user","type":"message"}],"#,
        r#""instructions":"ok","model":"m","parallel_tool_calls":true,"prompt_cache_key":"s","#,
        r#""store":false,"stream":true,"tools":[]}"#,
    );
    for _ in 0..2 {
        assert_eq!(codex.encode(&request, false).unwrap(), expected.as_bytes());
    }
    assert_eq!(
        serde_json::to_string(&chat.body(&request).unwrap()).unwrap(),
        concat!(
            r#"{"messages":[{"content":"ok","role":"system"},{"content":"hi\n","role":"user"}],"#,
            r#""model":"m","stream":true,"stream_options":{"include_usage":true},"tools":[]}"#,
        )
    );
}

#[test]
fn replay_estimates_count_the_encoded_bytes_of_matching_items() {
    let temp = tempfile::tempdir().unwrap();
    let codex = codex::Codex::new(codex_config(&temp, "m", "low")).unwrap();
    let chat = chat("https://example.com".into());
    let checkpoint = json!({"type":"compaction","encrypted_content":"opaque"});
    let summary = json!({"type":"compaction_summary","text":"é\n\"\\\u{0}"});
    let reasoning = json!({"type":"reasoning","reasoning_content":"one\ttwo"});
    let compacted = checkpoint.to_string().len() + summary.to_string().len();
    let total = compacted + reasoning.to_string().len();
    let message = |provider: &str| Message {
        role: "assistant".into(),
        replay: Some(Replay {
            provider: provider.into(),
            model: "m".into(),
            items: vec![checkpoint.clone(), summary.clone(), reasoning.clone()],
            ..Replay::default()
        }),
        ..Message::default()
    };
    assert_eq!(codex.replay_size(&message("codex")), compacted);
    assert_eq!(codex.replay_size(&message("")), compacted);
    assert_eq!(codex.replay_size(&message("fixture")), 0);
    assert_eq!(chat.replay_size(&message("fixture")), total);
    assert_eq!(chat.replay_size(&message("codex")), 0);
}

#[test]
fn codex_omits_producer_token_counts_when_replaying_journal_items() {
    const METADATA: &str = "internal_chat_message_metadata_passthrough";
    let temp = tempfile::tempdir().unwrap();
    let message = json!({
        "type":"message","role":"assistant",
        "content":[{"type":"output_text","text":"done"}],
        METADATA:{"turn_id":"turn-1","content_item_kinds":["future_kind"],"content_token_count":23}
    });
    let streamed = event(json!({"type":"response.completed","response":{"output":[message]}}));
    let next = event(json!({"type":"response.completed","response":{"output":[]}}));
    let (address, handle, _) = server(vec![(200, streamed), (200, next)]);
    let cancel = AtomicBool::new(false);
    let response = codex_fixture(&temp, &address)
        .complete(&Request::default(), &cancel, &mut |_| {})
        .unwrap();
    let replay = response.message.replay.as_ref().unwrap();
    assert_eq!(replay.provider, "codex-output");
    assert_eq!(replay.items, [message]);

    let legacy_item = json!({
        "type":"reasoning","summary":[],"encrypted_content":"opaque",
        METADATA:{"content_token_count":7}
    });
    let legacy = json!({
        "role":"assistant","replay":{"provider":"codex","model":"m","items":[legacy_item]}
    });
    let journal = temp.path().join("journal.jsonl");
    let mut file = fs::File::create(&journal).unwrap();
    for record in [
        json!({"seq":1,"time":"2026-10-23T12:00:00Z","type":"session","session":{"id":"a".repeat(32),"cwd":"/work","settings":{"provider":"codex","model":"m"}}}),
        json!({"seq":2,"time":"2026-10-23T12:00:00Z","type":"turn.start","turn_start":{"id":"turn"}}),
        json!({"seq":3,"time":"2026-10-23T12:00:00Z","type":"message","message":legacy}),
        json!({"seq":4,"time":"2026-10-23T12:00:00Z","type":"message","message":response.message}),
        json!({"seq":5,"time":"2026-10-23T12:00:00Z","type":"turn.end","turn_end":{"id":"turn","status":"done"}}),
    ] {
        writeln!(file, "{record}").unwrap();
    }
    drop(file);
    let mut reopened = ev_protocol::authority::AuthoritativeState::default();
    for line in fs::read_to_string(journal).unwrap().lines() {
        let line = bytes::Bytes::copy_from_slice(line.as_bytes());
        let raw = serde_json::from_slice(&line).unwrap();
        reopened.apply_line(&raw, &line).unwrap();
    }
    let messages = reopened.conversation("codex", "m");
    assert_eq!(messages[0].replay.as_ref().unwrap().items, [legacy_item]);
    assert_eq!(*messages[1], response.message);
    codex_fixture(&temp, &address)
        .complete(
            &Request {
                messages,
                ..Request::default()
            },
            &cancel,
            &mut |_| {},
        )
        .unwrap();

    let requests = handle.join().unwrap();
    let next = std::str::from_utf8(&requests[1]).unwrap();
    let (_, next) = next.split_once("\r\n\r\n").unwrap();
    let body: Value = serde_json::from_str(next).unwrap();
    assert_eq!(
        body["input"],
        json!([
            {"type":"reasoning","summary":[],"encrypted_content":"opaque",METADATA:{}},
            {"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}],
                METADATA:{"turn_id":"turn-1","content_item_kinds":["future_kind"]}}
        ])
    );
}

#[derive(Default)]
struct ClaudeHost {
    records: Vec<(Message, bool)>,
    progress: Vec<Progress>,
    approvals: usize,
    wait_cancel: bool,
}
impl claude::Host for ClaudeHost {
    fn progress(&mut self, p: Progress) {
        self.progress.push(p);
    }
    fn record(&mut self, m: Message, failed: bool) -> Result<(), Error> {
        self.records.push((m, failed));
        Ok(())
    }
    fn approve(
        &mut self,
        _call: &ToolCall,
        cancel: &AtomicBool,
    ) -> Result<Result<(), &'static str>, Error> {
        self.approvals += 1;
        if self.wait_cancel {
            let start = Instant::now();
            while !cancel.load(Ordering::Acquire) && start.elapsed() < STARTUP {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(cancel.load(Ordering::Acquire));
            return Ok(Err(claude::DENIED));
        }
        Ok(Ok(()))
    }
}
fn script(temp: &tempfile::TempDir, body: &str) -> claude::Claude {
    let path = temp.path().join("claude");
    fs::write(&path,format!("#!/bin/sh\nread -r init\nprintf '%s\\n' '{{\"type\":\"control_response\",\"response\":{{\"request_id\":\"ev-initialize\",\"subtype\":\"success\"}}}}'\nread -r input\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    claude::Claude {
        executable: path.to_string_lossy().into_owned(),
        ..Default::default()
    }
}
#[test]
fn claude_handshake_records_approved_tool_and_deduplicates_streamed_text() {
    let temp = tempfile::tempdir().unwrap();
    let provider = script(
        &temp,
        r#"
cat <<'FRAME'
{"type":"assistant","uuid":"proposal","message":{"id":"m","content":[{"type":"tool_use","id":"c","name":"Read","input":{"file":"a"}}]}}
{"type":"control_request","request_id":"approval","request":{"subtype":"hook_callback","callback_id":"ev-before-tool","tool_use_id":"c","input":{"hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{"file":"a"}}}}
FRAME
read -r approval
cat <<'FRAMES'
{"type":"assistant","uuid":"one","message":{"id":"m","content":[{"type":"tool_use","id":"c","name":"Read","input":{"file":"a"}}]}}
{"type":"user","uuid":"two","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":"file bytes"}]}}
{"type":"stream_event","event":{"type":"message_start","message":{"id":"text"}}}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ans"}}}
{"type":"assistant","uuid":"three","message":{"id":"text","content":[{"type":"text","text":"answer"}]}}
{"type":"assistant","uuid":"three","message":{"id":"text","content":[{"type":"text","text":"answer"}]}}
{"type":"result","subtype":"success","usage":{"input_tokens":2,"output_tokens":1}}
FRAMES
"#,
    );
    let mut host = ClaudeHost::default();
    let usage = provider
        .run(
            &Request::default(),
            temp.path(),
            &BTreeMap::new(),
            &AtomicBool::new(false),
            &mut host,
        )
        .unwrap();
    assert_eq!(host.approvals, 1);
    assert_eq!(host.records.len(), 3);
    assert_eq!(host.records[1].0.text, "file bytes");
    assert_eq!(host.records[2].0.text, "answer");
    assert_eq!(
        host.progress,
        vec![Progress::Text("ans".into()), Progress::Text("wer".into())]
    );
    assert_eq!(usage.input_tokens, 2);
}
#[test]
fn claude_cancellation_reader_unblocks_pending_approval() {
    let temp = tempfile::tempdir().unwrap();
    let provider = script(
        &temp,
        r#"
printf '%s\n' '{"type":"control_request","request_id":"approval","request":{"subtype":"hook_callback","callback_id":"ev-before-tool","tool_use_id":"c","input":{"hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{"file":"a"}}}}'
sleep 0.05
printf '%s\n' '{"type":"control_cancel_request","request_id":"approval"}'
read -r approval
printf '%s\n' '{"type":"result","subtype":"success"}'
"#,
    );
    let mut host = ClaudeHost {
        wait_cancel: true,
        ..ClaudeHost::default()
    };
    provider
        .run(
            &Request::default(),
            temp.path(),
            &BTreeMap::new(),
            &AtomicBool::new(false),
            &mut host,
        )
        .unwrap();
    assert_eq!(host.approvals, 1);
}
/// How long a test waits for a scripted Claude Code to come up; generous
/// because a loaded machine can take seconds to start a shell.
const STARTUP: Duration = Duration::from_secs(60);
/// Waits until the script creates `marker`. A run that ends first stops the
/// wait, so the caller's assertion on its result shows why it never started.
fn wait_for_marker<T>(marker: &Path, run: &std::thread::ScopedJoinHandle<'_, T>) {
    let until = Instant::now() + STARTUP;
    while !marker.exists() && !run.is_finished() {
        assert!(
            Instant::now() < until,
            "Claude Code did not create {}",
            marker.display()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
/// How long a Claude run takes to return after `cancel` sets its flag,
/// while Claude Code is still working on its answer.
fn claude_cancel_latency(cancel: fn(&AtomicBool)) -> Duration {
    let temp = tempfile::tempdir().unwrap();
    let started = temp.path().join("started");
    let provider = script(&temp, &format!(": > '{}'\nsleep 30", started.display()));
    let flag = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let caller = scope.spawn(|| {
            let result = provider.run(
                &Request::default(),
                temp.path(),
                &BTreeMap::new(),
                &flag,
                &mut ClaudeHost::default(),
            );
            (result, Instant::now())
        });
        wait_for_marker(&started, &caller);
        let start = Instant::now();
        cancel(&flag);
        let (result, returned) = caller.join().unwrap();
        assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
        returned.duration_since(start)
    })
}
#[test]
fn a_signalled_cancel_ends_a_claude_run_at_once() {
    let latency = claude_cancel_latency(|flag| {
        flag.store(true, Ordering::Release);
        crate::wake_cancelled();
    });
    assert!(latency < Duration::from_millis(100), "{latency:?}");
}
#[test]
fn a_claude_run_sees_an_unsignalled_cancel_by_the_recheck() {
    let latency = claude_cancel_latency(|flag| flag.store(true, Ordering::Release));
    assert!(
        latency < crate::RECHECK + Duration::from_millis(250),
        "{latency:?}"
    );
}
/// How long a Claude run takes from start to end when Claude Code writes
/// `frames` ignored frames at once before its result.
fn claude_burst(frames: usize) -> Duration {
    let temp = tempfile::tempdir().unwrap();
    let burst = temp.path().join("burst");
    fs::write(&burst, "{\"type\":\"system\"}\n".repeat(frames)).unwrap();
    let provider = script(
        &temp,
        &format!(
            "cat '{}'\nprintf '%s\\n' '{{\"type\":\"result\",\"subtype\":\"success\"}}'",
            burst.display()
        ),
    );
    let start = Instant::now();
    provider
        .run(
            &Request::default(),
            temp.path(),
            &BTreeMap::new(),
            &AtomicBool::new(false),
            &mut ClaudeHost::default(),
        )
        .unwrap();
    start.elapsed()
}
#[test]
fn a_claude_run_ends_once_claude_code_exits() {
    // the first run of the process pays for the shared runtime.
    claude_burst(0);
    // a busy machine can slow one run, but missing the exit slows them all.
    let runs: Vec<_> = (0..5).map(|_| claude_burst(0)).collect();
    let fastest = runs.iter().min().unwrap();
    assert!(*fastest < Duration::from_secs(1), "{runs:?}");
}
#[test]
fn a_claude_run_takes_a_burst_beyond_its_channel_without_pauses() {
    // a burst of 78 times the channel reaches the run whole.
    claude_burst(20_000);
    // a pause is a reader that sleeps while the channel has room. how long
    // a burst takes says little about that on a busy machine, so show the
    // wait itself: one thread runs both sides in order, and the frame the
    // run takes hands its room to the waiting reader before anything else
    // runs, with no clock involved.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (send, mut receive) = tokio::sync::mpsc::channel(1);
        send.try_send(Ok(json!("first"))).unwrap();
        let reader = tokio::spawn({
            let send = send.clone();
            async move { claude::queue_when_room(&send, Ok(json!("second"))).await }
        });
        // the reader runs until it waits.
        tokio::task::yield_now().await;
        assert!(!reader.is_finished(), "the reader queued without room");
        assert_eq!(receive.try_recv().unwrap().unwrap(), "first");
        assert_eq!(
            send.capacity(),
            0,
            "the room the run made is free: the reader was not waiting for it"
        );
        assert_eq!(reader.await.unwrap(), Some(true));
        assert_eq!(receive.try_recv().unwrap().unwrap(), "second");
    });
}
#[test]
fn a_cancel_stops_a_reader_waiting_for_room_in_the_channel() {
    let temp = tempfile::tempdir().unwrap();
    let burst = temp.path().join("burst");
    fs::write(&burst, "{\"type\":\"system\"}\n".repeat(1000)).unwrap();
    let started = temp.path().join("started");
    // the run waits on its host's approval while frames fill the channel.
    let provider = script(
        &temp,
        &format!(
            r#"printf '%s\n' '{{"type":"control_request","request_id":"approval","request":{{"subtype":"hook_callback","callback_id":"ev-before-tool","tool_use_id":"c","input":{{"hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{{}}}}}}}}'
cat '{}'
: > '{}'
sleep 30"#,
            burst.display(),
            started.display()
        ),
    );
    let flag = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let caller = scope.spawn(|| {
            let mut host = ClaudeHost {
                wait_cancel: true,
                ..ClaudeHost::default()
            };
            let result = provider.run(
                &Request::default(),
                temp.path(),
                &BTreeMap::new(),
                &flag,
                &mut host,
            );
            (result, Instant::now())
        });
        wait_for_marker(&started, &caller);
        let start = Instant::now();
        flag.store(true, Ordering::Release);
        crate::wake_cancelled();
        let (result, returned) = caller.join().unwrap();
        assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
        let latency = returned.duration_since(start);
        assert!(latency < Duration::from_secs(1), "{latency:?}");
    });
}
#[test]
fn claude_cannot_record_unapproved_native_tool_work() {
    let temp = tempfile::tempdir().unwrap();
    let provider = script(
        &temp,
        r#"printf '%s\n' '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":"unapproved execution"}]}}'"#,
    );
    let mut host = ClaudeHost::default();
    assert!(
        provider
            .run(
                &Request::default(),
                temp.path(),
                &BTreeMap::new(),
                &AtomicBool::new(false),
                &mut host
            )
            .is_err()
    );
    assert_eq!(host.records, [] as [(ev_protocol::model::Message, bool); 0]);
}
#[test]
fn claude_history_excludes_native_replay_and_quotes_original_roles() {
    let request = Request {
        messages: vec![Arc::new(Message {
            role: "user".into(),
            text: "request".into(),
            replay: Some(Replay {
                provider: "codex".into(),
                model: "m".into(),
                items: vec![json!({"encrypted":"secret"})],
                ..Replay::default()
            }),
            ..Message::default()
        })],
        ..Request::default()
    };
    let history = claude::history(&request).unwrap().to_string();
    assert!(!history.contains("secret"));
    assert!(history.contains("quoted, attributed conversation context"));
    assert!(history.contains("request"));
}
#[test]
fn claude_history_omits_large_images_without_reading_them() {
    let request = Request {
        messages: vec![Arc::new(Message {
            role: "tool".into(),
            text: "captured screenshot".into(),
            attachments: vec![Attachment {
                r#ref: "a".repeat(64),
                mime: "image/png".into(),
                size: 9 << 20,
                ..Attachment::default()
            }],
            ..Message::default()
        })],
        blobs: Some(Arc::new(|_: &str| {
            panic!("oversized image must not be read")
        })),
        ..Request::default()
    };
    let history = claude::history(&request).unwrap().to_string();
    assert!(history.contains("omitted"));
    assert!(history.contains("retained in session"));
}

#[test]
fn claude_history_accepts_exact_encoded_boundary_with_small_image() {
    let message = Message {
        role: "user".into(),
        text: "x".into(),
        attachments: vec![Attachment {
            r#ref: "a".repeat(64),
            mime: "image/png".into(),
            size: 1,
            ..Attachment::default()
        }],
        ..Message::default()
    };
    let mut request = Request {
        messages: vec![Arc::new(message)],
        blobs: Some(Arc::new(|_: &str| Ok(vec![0]))),
        ..Request::default()
    };
    let base = serde_json::to_vec(&claude::history(&request).unwrap())
        .unwrap()
        .len();
    Arc::make_mut(&mut request.messages[0]).text = "a".repeat((8 << 20) - base + 1);
    let history = claude::history(&request).unwrap();
    assert_eq!(serde_json::to_vec(&history).unwrap().len(), 8 << 20);
    assert_eq!(history.as_array().unwrap().last().unwrap()["type"], "image");
}

#[test]
fn claude_history_prefers_recent_images_within_encoded_budget() {
    let reads = Arc::new(AtomicUsize::new(0));
    let observed = reads.clone();
    let request = Request {
        messages: (0..3)
            .map(|index| {
                Arc::new(Message {
                    role: "tool".into(),
                    attachments: vec![Attachment {
                        r#ref: format!("{index:064x}"),
                        mime: "image/png".into(),
                        size: 3 << 20,
                        ..Attachment::default()
                    }],
                    ..Message::default()
                })
            })
            .collect(),
        blobs: Some(Arc::new(move |reference: &str| {
            observed.fetch_add(1, Ordering::Relaxed);
            Ok(vec![if reference.ends_with('2') { 2 } else { 1 }; 3 << 20])
        })),
        ..Request::default()
    };
    let history = claude::history(&request).unwrap();
    let blocks = history.as_array().unwrap();
    let images: Vec<_> = blocks
        .iter()
        .filter(|block| block["type"] == "image")
        .collect();
    assert_eq!(images.len(), 1);
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    assert!(
        images[0]["source"]["data"]
            .as_str()
            .unwrap()
            .starts_with("AgIC")
    );
    assert!(serde_json::to_vec(&history).unwrap().len() <= 8 << 20);
}

#[test]
fn claude_history_of_a_later_turn_repeats_the_earlier_blocks() {
    let gif: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let message = |role: &str, text: &str, images: usize| Message {
        role: role.into(),
        text: text.into(),
        attachments: (0..images)
            .map(|_| ev_protocol::model::Attachment {
                r#ref: "a".repeat(64),
                name: "image".into(),
                mime: "image/gif".into(),
                size: 1,
                ..ev_protocol::model::Attachment::default()
            })
            .collect(),
        ..Message::default()
    };
    let mut request = Request {
        messages: vec![Arc::new(message("user", "first", 1))],
        blobs: Some(Arc::new(move |_: &str| Ok(gif.to_vec()))),
        ..Request::default()
    };
    let first = claude::history(&request).unwrap();
    request.messages.extend(
        [
            message("assistant", "answer", 0),
            message("tool", "seen", 2),
            message("user", "second", 0),
        ]
        .map(Arc::new),
    );
    let second = claude::history(&request).unwrap();
    let (first, second) = (first.as_array().unwrap(), second.as_array().unwrap());
    // intro, first input and its image; then the turn and its images.
    assert_eq!(first.len(), 3);
    assert_eq!(second[..3], first[..]);
    let kinds: Vec<_> = second.iter().map(|b| b["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["text", "text", "image", "text", "image", "image"]);
    let lines = second[3]["text"].as_str().unwrap();
    assert_eq!(lines.lines().count(), 3);
    assert!(lines.lines().last().unwrap().contains("second"));
}

#[test]
fn failed_completion_preserves_consumed_tokens_for_budget_accounting() {
    let temp = tempfile::tempdir().unwrap();
    let token=format!("a.{}.c",URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"exp":chrono::Utc::now().timestamp()+3600,"https://api.openai.com/auth":{"chatgpt_account_id":"account"}})).unwrap()));
    auth::replace(
        &temp.path().join("auth.json"),
        &serde_json::to_vec(&json!({"tokens":{"access_token":token,"account_id":"account"}}))
            .unwrap(),
    )
    .unwrap();
    let body = event(
        json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":20,"output_tokens":5}}}),
    );
    let (address, handle, _) = server(vec![(200, body)]);
    let provider = codex::Codex::new(codex::Config {
        model: "m".into(),
        effort: "low".into(),
        home: temp.path().join("ev"),
        codex_home: temp.path().to_path_buf(),
        version: "fixture".into(),
    })
    .unwrap()
    .with_test_endpoint(&address)
    .unwrap();
    let error = provider
        .complete(
            &Request {
                max_output_tokens: Some(4096),
                ..Request::default()
            },
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap_err();
    assert_eq!(error.usage().input_tokens, 20);
    assert_eq!(error.usage().output_tokens, 5);
    assert!(matches!(error.cause(), Error::Protocol(_)));
    let requests = handle.join().unwrap();
    let request = &requests[0];
    let split = request
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap()
        + 4;
    let body: Value = serde_json::from_slice(&request[split..]).unwrap();
    assert_eq!(body["max_output_tokens"], 4096);
}

#[test]
fn scoped_output_caps_reach_chat_wire_and_invalid_values_fail_locally() {
    let (address, server, _) = server(vec![(200, finish())]);
    let provider = chat(address);
    let mut request = Request::default();
    assert!(
        provider
            .body(&request)
            .unwrap()
            .get("max_completion_tokens")
            .is_none()
    );
    request.max_output_tokens = Some(4096);
    provider
        .complete(&request, &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    let requests = server.join().unwrap();
    let split = requests[0]
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap()
        + 4;
    let wire: Value = serde_json::from_slice(&requests[0][split..]).unwrap();
    assert_eq!(wire["max_completion_tokens"], 4096);
    assert!(wire.get("max_tokens").is_none());
    let temp = tempfile::tempdir().unwrap();
    let codex = codex::Codex::new(codex::Config {
        model: "m".into(),
        effort: "low".into(),
        home: temp.path().join("ev"),
        codex_home: temp.path().to_path_buf(),
        version: "fixture".into(),
    })
    .unwrap();
    assert!(
        codex
            .body(&Request::default())
            .unwrap()
            .get("max_output_tokens")
            .is_none()
    );
    for invalid in [0, 1, 15, u32::MAX] {
        request.max_output_tokens = Some(invalid);
        assert!(matches!(
            provider.complete(&request, &AtomicBool::new(false), &mut |_| {}),
            Err(Error::Protocol(_))
        ));
        // no auth exists: local validation must precede all credential reads.
        assert!(matches!(
            codex.complete(&request, &AtomicBool::new(false), &mut |_| {}),
            Err(Error::Protocol(_))
        ));
    }
}

#[test]
fn context_limit_after_reasoning_is_terminal_and_cannot_trigger_compaction() {
    let body = event(
        json!({"choices":[{"index":0,"delta":{"reasoning":"started"},"finish_reason":null}]}),
    ) + &event(
        json!({"error":{"code":"context_length_exceeded","message":"context overflow after output"}}),
    );
    let (address, handle, count) = server(vec![(200, body)]);
    let provider = chat(address);
    let error = provider
        .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap_err();
    assert!(
        !matches!(error.cause(), Error::ContextLimit(_)),
        "a native loop must not compact and replay observed work"
    );
    assert_eq!(count.load(Ordering::Acquire), 1);
    handle.join().unwrap();
}
#[test]
fn prose_only_context_refusal_can_trigger_safe_compaction_before_output() {
    let (address, handle, count) = server(vec![(
        400,
        "{\"error\":{\"message\":\"This model has a maximum context length of 100 tokens\"}}"
            .into(),
    )]);
    let provider = chat(address);
    let error = provider
        .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap_err();
    assert!(matches!(error.cause(), Error::ContextLimit(_)));
    assert_eq!(count.load(Ordering::Acquire), 1);
    handle.join().unwrap();
}

#[test]
fn an_explicit_context_code_can_recover_from_a_size_or_validation_error() {
    for (status, code) in [
        (422, "input_too_long"),
        (413, "context_length_exceeded"),
        (422, "context_window_exceeded"),
    ] {
        for (reason, compact) in [(code, true), ("invalid_request", false)] {
            let body = json!({"error":{"code":reason,"message":"input is too long"}});
            let (address, handle, _) = server(vec![(status, body.to_string())]);
            let error = chat(address)
                .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
                .unwrap_err();
            assert_eq!(handle.join().unwrap().len(), 1);
            assert_eq!(
                matches!(error.cause(), Error::ContextLimit(_)),
                compact,
                "{status} {reason}: {error}"
            );
        }
    }
}

#[test]
fn a_temporary_failure_with_a_context_code_still_retries() {
    for body in [
        json!([{"error":{"code":"context_length_exceeded","message":"busy"}}]),
        json!({"error":"busy","code":"context_length_exceeded"}),
    ] {
        let (address, handle, _) = server(vec![(503, body.to_string()), (200, finish())]);
        let response = chat(address)
            .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
            .unwrap();
        assert_eq!(response.message.text, "answer");
        assert_eq!(handle.join().unwrap().len(), 2);
    }
}

#[test]
fn each_endpoint_s_words_for_a_long_conversation_can_trigger_compaction() {
    let refuse = |body: Value| {
        let (address, handle, _) = server(vec![(400, body.to_string())]);
        let error = chat(address)
            .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
            .unwrap_err();
        handle.join().unwrap();
        error
    };
    for message in [
        "prompt is too long: 215400 tokens > 200000 maximum",
        "the request exceeds the available context size, try increasing it",
        "The input token count (135538) exceeds the maximum number of tokens allowed (131072).",
        "Your request exceeded model token limit: 262144 (requested: 270000)",
        "Input is too long for requested model.",
        "Input token length too long",
        "tokens in request more than max tokens allowed",
        "Prompt exceeds max length",
        "<400> InternalError.Algo.InvalidParameter: Range of input length should be [1, 129024]",
        "Total message token length exceed model limit (10000000 tokens).",
    ] {
        let error = refuse(json!({"error":{"code":400,"message":message}}));
        assert!(matches!(error.cause(), Error::ContextLimit(_)), "{error}");
        assert!(error.to_string().contains(message), "{error}");
    }
    // the refusal may come in an array, or its words as the error itself.
    for body in [
        json!([{"error":{"code":400,"status":"INVALID_ARGUMENT","message":"The input token count (9) exceeds the maximum number of tokens allowed (8)."}}]),
        json!({"code":"invalid argument","error":"This model's maximum prompt length is 8 but the request contains 9 tokens."}),
    ] {
        let error = refuse(body);
        assert!(matches!(error.cause(), Error::ContextLimit(_)), "{error}");
    }
    // Z.ai's number says it where the words are not English.
    let error = refuse(json!({"error":{"code":"1261","message":"Prompt 超长"}}));
    assert!(matches!(error.cause(), Error::ContextLimit(_)), "{error}");
    // another refused length is not the conversation's.
    for message in [
        "max_tokens: 300000 > 200000, which is the maximum allowed number of output tokens",
        "tools.0.function.name is too long",
        "The input token count must be at least 1",
    ] {
        let error = refuse(json!({"error":{"code":400,"message":message}}));
        assert!(!matches!(error.cause(), Error::ContextLimit(_)), "{error}");
    }
}

#[test]
fn a_request_over_the_whole_minute_s_tokens_is_compacted_and_not_repeated() {
    let refused = |status: u16, message: &str| {
        let error = json!({"message":message,"type":"tokens","code":"rate_limit_exceeded"});
        (status, json!({"error":error}).to_string())
    };
    let too_large = "Request too large for organization org-1 on tokens per min (TPM): Limit 250000, Requested 258762.";
    for status in [413, 429] {
        let (address, _, sent) = server(vec![refused(status, too_large), (200, finish())]);
        let error = chat(address)
            .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
            .unwrap_err();
        assert_eq!(sent.load(Ordering::Acquire), 1);
        assert!(matches!(error.cause(), Error::ContextLimit(_)), "{error}");
        assert!(error.to_string().contains("Requested 258762"), "{error}");
    }
    // one that fits the limit only waits for its turn.
    let busy = "Rate limit reached for model on tokens per min (TPM): Limit 250000, Used 249000, Requested 2000.";
    let (address, handle, _) = server(vec![refused(429, busy), (200, finish())]);
    chat(address)
        .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    assert_eq!(handle.join().unwrap().len(), 2);
}

#[test]
fn an_answer_that_ends_as_z_ai_ends_it_is_compacted_or_tried_again() {
    let ended = |text: &str, reason: &str| {
        let delta = json!({"role":"assistant","content":text});
        let chunk = json!({"choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
        (200, event(chunk) + "data: [DONE]\n\n")
    };
    let window = "model_context_window_exceeded";
    for (answers, outcome) in [
        (vec![ended("", window)], "no longer fits"),
        // what the user has already read must not come again.
        (vec![ended("partial", window)], "failed after output"),
        (vec![ended("", "sensitive")], "content filter"),
        (vec![ended("half", "network_error"), (200, finish())], ""),
    ] {
        let sent = answers.len();
        let (address, handle, _) = server(answers);
        let answer =
            chat(address).complete(&Request::default(), &AtomicBool::new(false), &mut |_| {});
        assert_eq!(handle.join().unwrap().len(), sent);
        match answer {
            Ok(answer) => assert_eq!((answer.message.text.as_str(), outcome), ("answer", "")),
            Err(error) => {
                assert!(!outcome.is_empty(), "{error}");
                assert!(error.to_string().contains(outcome), "{error}");
                let fits = !matches!(error.cause(), Error::ContextLimit(_));
                assert_eq!(fits, outcome != "no longer fits", "{error}");
            }
        }
    }
}

#[test]
fn a_refusal_in_an_array_or_as_plain_words_keeps_its_reason() {
    for (body, code) in [
        (
            json!([{"error":{"code":403,"message":"the key has no access"}}]),
            "403",
        ),
        (
            json!({"code":"forbidden","error":"the key has no access"}),
            "forbidden",
        ),
    ] {
        let (address, handle, _) = server(vec![(403, body.to_string())]);
        let error = chat(address)
            .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
            .unwrap_err();
        handle.join().unwrap();
        let error = error.to_string();
        assert!(error.contains("the key has no access"), "{error}");
        assert!(error.contains(code), "{error}");
    }
}

#[test]
fn a_model_that_writes_a_broken_tool_call_is_asked_again() {
    let groq = json!({"error":{
        "message":"Failed to call a function. Please adjust your prompt. See 'failed_generation' for more details.",
        "type":"invalid_request_error","code":"tool_use_failed","failed_generation":"<function=shell{"
    }});
    let gemini = |reason: &str| {
        let chunk =
            json!({"choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":reason}]});
        (200, event(chunk) + "data: [DONE]\n\n")
    };
    for broken in [
        (400, groq.to_string()),
        (200, event(groq)),
        gemini("function_call_filter: MALFORMED_FUNCTION_CALL"),
        gemini("MALFORMED_FUNCTION_CALL"),
    ] {
        let (address, _, sent) = server(vec![broken.clone(), broken, (200, finish())]);
        let answer = chat(address)
            .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
            .unwrap();
        assert_eq!(answer.message.text, "answer");
        assert_eq!(sent.load(Ordering::Acquire), 3);
    }
}

#[test]
fn malformed_claude_stdout_cancels_a_host_waiting_for_approval() {
    struct WaitingHost {
        marker: PathBuf,
    }
    impl claude::Host for WaitingHost {
        fn progress(&mut self, _: Progress) {}
        fn record(&mut self, _: Message, _: bool) -> Result<(), Error> {
            Ok(())
        }
        fn approve(
            &mut self,
            _: &ToolCall,
            cancel: &AtomicBool,
        ) -> Result<Result<(), &'static str>, Error> {
            fs::write(&self.marker, b"waiting")?;
            let until = Instant::now() + Duration::from_secs(10);
            while !cancel.load(Ordering::Acquire) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(cancel.load(Ordering::Acquire));
            Ok(Err(claude::DENIED))
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let provider = script(
        &temp,
        r#"
printf '%s\n' '{"type":"control_request","request_id":"approval","request":{"subtype":"hook_callback","callback_id":"ev-before-tool","tool_use_id":"c","input":{"hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{}}}}'
while ! test -f "$WAIT_MARKER"; do sleep 0.005; done
printf '%s\n' '{invalid json'
"#,
    );
    let marker = temp.path().join("waiting");
    let environment =
        BTreeMap::from([("WAIT_MARKER".into(), marker.to_string_lossy().into_owned())]);
    let mut host = WaitingHost { marker };
    // the host asserts that it saw the cancel.
    assert!(
        provider
            .run(
                &Request::default(),
                temp.path(),
                &environment,
                &AtomicBool::new(false),
                &mut host
            )
            .is_err()
    );
}
#[test]
fn provider_errors_preserve_operator_recovery_hints_without_echoing_keys() {
    for (status, message, hint) in [
        (402, "credits needed", "add credits"),
        (403, "flagged by moderation", "rephrase"),
        (401, "bad fixture-key", "check the API key"),
    ] {
        let body = json!({"error":{"message":message}}).to_string();
        let (address, handle, _) = server(vec![(status, body)]);
        let error = chat(address)
            .complete(
                &Request {
                    single_attempt: true,
                    ..Request::default()
                },
                &AtomicBool::new(false),
                &mut |_| {},
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains(hint), "{error}");
        assert!(!error.contains("fixture-key"));
        handle.join().unwrap();
    }
}

fn codex_fixture(temp: &tempfile::TempDir, address: &str) -> codex::Codex {
    codex_fixture_with_model(temp, address, "m", "low")
}

fn codex_fixture_with_model(
    temp: &tempfile::TempDir,
    address: &str,
    model: &str,
    effort: &str,
) -> codex::Codex {
    let token = format!(
        "a.{}.c",
        URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&json!({"exp":chrono::Utc::now().timestamp()+3600})).unwrap()
        )
    );
    auth::replace(
        &temp.path().join("auth.json"),
        &serde_json::to_vec(&json!({"tokens":{"access_token":token,"account_id":"account"}}))
            .unwrap(),
    )
    .unwrap();
    codex::Codex::new(codex_config(temp, model, effort))
        .unwrap()
        .with_test_endpoint(address)
        .unwrap()
}

fn codex_config(temp: &tempfile::TempDir, model: &str, effort: &str) -> codex::Config {
    codex::Config {
        model: model.into(),
        effort: effort.into(),
        home: temp.path().join("ev"),
        codex_home: temp.path().to_path_buf(),
        version: "fixture".into(),
    }
}

#[test]
fn codex_supported_efforts_round_trip_from_settings_to_requests() {
    let temp = tempfile::tempdir().unwrap();
    let store = config::Store::new(
        temp.path().to_path_buf(),
        temp.path().to_path_buf(),
        BTreeMap::new(),
    );
    let done = event(
        json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"done"}]}]}}),
    );
    let (address, requests, _) = server(vec![(200, done.clone()), (200, done)]);
    let cases = [("gpt-6.2-sol", "xhigh"), ("gpt-6.2-astra", "max")];
    let supported = json!(["low", "medium", "high", "xhigh", "max"]);
    for (model, effort) in cases {
        let (mut config, revision) = store.config().unwrap();
        config.defaults.work.model = model.into();
        config.defaults.work.effort = effort.into();
        store.save_defaults(&revision, config.defaults).unwrap();
        let assignment = store.config().unwrap().0.defaults.work;
        assert_eq!(assignment.effort, effort);
        assert_eq!(
            store.catalog().unwrap()["providers"][0]["model_efforts"][model],
            supported
        );
        assert_eq!(
            store.read().unwrap()["providers"][0]["model_efforts"][model],
            supported
        );
        let codex =
            codex_fixture_with_model(&temp, &address, &assignment.model, &assignment.effort);
        codex
            .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
            .unwrap();
    }
    let requests = requests.join().unwrap();
    assert_eq!(requests.len(), cases.len());
    for (request, (model, effort)) in requests.iter().zip(cases) {
        let request = String::from_utf8_lossy(request);
        let (_, body) = request.split_once("\r\n\r\n").unwrap();
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["model"], model);
        assert_eq!(body["reasoning"]["effort"], effort);
    }
    let (mut config, revision) = store.config().unwrap();
    config.defaults.work.effort = "ultra".into();
    assert!(store.save_defaults(&revision, config.defaults).is_err());

    let known = codex_fixture_with_model(&temp, &address, "gpt-6.2-sol", "minimal");
    let body = known.body(&Request::default()).unwrap();
    assert_eq!(body["reasoning"]["effort"], "low");
    let unsupported = codex_config(&temp, "gpt-6.2-sol", "ultra");
    assert!(codex::Codex::new(unsupported).is_err());
}

#[test]
fn codex_keeps_streamed_final_text_after_reopening_the_journal() {
    for content_index in [Some(0), None] {
        check_codex_streamed_final_text_after_reopen(content_index);
    }
}
fn check_codex_streamed_final_text_after_reopen(content_index: Option<u64>) {
    let temp = tempfile::tempdir().unwrap();
    let mut delta = json!({"type":"response.output_text.delta","output_index":1,"delta":"answer"});
    if let Some(content_index) = content_index {
        delta["content_index"] = json!(content_index);
    }
    let streamed = [
        json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","phase":"commentary","content":[{"type":"output_text","text":"checking"}]}}),
        json!({"type":"response.output_item.added","output_index":1,"item":{"type":"message","phase":"final_answer","content":[]}}),
        delta,
        json!({"type":"response.completed","response":{}}),
    ]
    .into_iter()
    .map(event)
    .collect::<String>();
    let next = event(json!({"type":"response.completed","response":{"output":[]}}));
    let (address, handle, _) = server(vec![(200, streamed), (200, next)]);
    let provider = codex_fixture(&temp, &address);
    let cancel = AtomicBool::new(false);
    let mut progress = Vec::new();
    let response = provider
        .complete(&Request::default(), &cancel, &mut |p| progress.push(p))
        .unwrap();
    assert_eq!(progress, [Progress::Text("answer".into())]);
    assert_eq!(response.message.text, "checkinganswer");
    assert_eq!(response.message.phase, "final_answer");

    let reopened = reopen_codex_journal(
        &temp,
        &response.message,
        [json!({"type":"turn.end","turn_end":{"id":"turn","status":"done"}})],
    );
    assert_eq!(reopened.final_answer, 3);
    let messages = reopened.conversation("codex", "m");
    assert_eq!(*messages[0], response.message);
    assert_eq!(
        replayed_codex_input(&temp, &address, messages, handle),
        json!([{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"checkinganswer"}]}])
    );
}

#[test]
fn codex_keeps_exact_tool_arguments_after_reopening_the_journal() {
    let temp = tempfile::tempdir().unwrap();
    let reasoning = json!({"type":"reasoning","id":"r","encrypted_content":"opaque"});
    let noncanonical = r#"{ "path" : "second" }"#;
    // call IDs sort in the opposite order from their output indices.
    let streamed = [
        json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
        json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","call_id":"call-z","name":"read"}}),
        json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":r#"{"path":"#}),
        json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":r#""first"}"#}),
        json!({"type":"response.output_item.done","output_index":2,"item":{"type":"function_call","call_id":"call-a","name":"read","arguments":noncanonical}}),
        json!({"type":"response.completed","response":{}}),
    ]
    .into_iter()
    .map(event)
    .collect::<String>();
    let next = event(json!({"type":"response.completed","response":{"output":[]}}));
    let (address, handle, _) = server(vec![(200, streamed), (200, next)]);
    let response = codex_fixture(&temp, &address)
        .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    let expected_calls = [
        ToolCall {
            id: "call-z".into(),
            name: "read".into(),
            arguments: json!({"path":"first"}),
        },
        ToolCall {
            id: "call-a".into(),
            name: "read".into(),
            arguments: json!({"path":"second"}),
        },
    ];
    assert_eq!(response.message.tool_calls, expected_calls);

    let reopened = reopen_codex_journal(
        &temp,
        &response.message,
        ["call-z", "call-a"].map(|id| {
            json!({"type":"message","message":{"role":"tool","tool_call_id":id,"text":"found"}})
        }),
    );
    let messages = reopened.conversation("codex", "m");
    assert_eq!(messages[0].tool_calls, expected_calls);
    assert_eq!(
        replayed_codex_input(&temp, &address, messages, handle),
        json!([
            reasoning,
            {"type":"function_call","call_id":"call-z","name":"read","arguments":r#"{"path":"first"}"#},
            {"type":"function_call","call_id":"call-a","name":"read","arguments":noncanonical},
            {"type":"function_call_output","call_id":"call-z","output":"found"},
            {"type":"function_call_output","call_id":"call-a","output":"found"},
        ])
    );
}

fn reopen_codex_journal(
    temp: &tempfile::TempDir,
    message: &Message,
    following: impl IntoIterator<Item = Value>,
) -> ev_protocol::authority::AuthoritativeState {
    let mut recorded = serde_json::to_value(message).unwrap();
    recorded["call"] = json!({"start":"2026-10-23T12:00:00Z","model":"m","record_end":0});
    let journal = temp.path().join("journal.jsonl");
    let mut file = fs::File::create(&journal).unwrap();
    let head = [
        json!({"type":"session","session":{"id":"a".repeat(32),"cwd":"/work","settings":{"provider":"codex","model":"m"}}}),
        json!({"type":"turn.start","turn_start":{"id":"turn"}}),
        json!({"type":"message","message":recorded}),
    ];
    for (index, mut record) in head.into_iter().chain(following).enumerate() {
        record["seq"] = json!(index + 1);
        record["time"] = json!("2026-10-23T12:00:00Z");
        writeln!(file, "{record}").unwrap();
    }
    drop(file);
    let mut reopened = ev_protocol::authority::AuthoritativeState::default();
    for line in fs::read_to_string(journal).unwrap().lines() {
        let line = bytes::Bytes::copy_from_slice(line.as_bytes());
        let raw = serde_json::from_slice(&line).unwrap();
        reopened.apply_line(&raw, &line).unwrap();
    }
    reopened
}

fn replayed_codex_input(
    temp: &tempfile::TempDir,
    address: &str,
    messages: Vec<Arc<Message>>,
    handle: std::thread::JoinHandle<Vec<Vec<u8>>>,
) -> Value {
    codex_fixture(temp, address)
        .complete(
            &Request {
                messages,
                ..Request::default()
            },
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();

    let requests = handle.join().unwrap();
    assert_eq!(requests.len(), 2);
    let next = std::str::from_utf8(&requests[1]).unwrap();
    let (_, next) = next.split_once("\r\n\r\n").unwrap();
    let body: Value = serde_json::from_str(next).unwrap();
    body["input"].clone()
}
#[test]
fn codex_retries_a_503_context_code_without_compacting() {
    let failed =
        json!({"error":{"code":"context_length_exceeded","message":"temporarily unavailable"}});
    let done = event(
        json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}]}}),
    );
    let request = Request {
        messages: vec![Arc::new(Message {
            role: "user".into(),
            text: "keep the original history".into(),
            ..Message::default()
        })],
        ..Request::default()
    };
    for failures in [1, MAX_ATTEMPTS] {
        let temp = tempfile::tempdir().unwrap();
        let mut replies = vec![(503, failed.to_string()); failures];
        // an attempt past the cap receives a reply rather than waiting to reconnect.
        replies.push((200, done.clone()));
        let (address, handle, _) = server(replies);
        let response =
            codex_fixture(&temp, &address).complete(&request, &AtomicBool::new(false), &mut |_| {});
        let sent = handle.join().unwrap();
        if failures == MAX_ATTEMPTS {
            let error = response.unwrap_err();
            assert!(
                matches!(error.cause(), Error::Provider { status: 503, code, .. } if code == "context_length_exceeded")
            );
            assert_eq!(sent.len(), MAX_ATTEMPTS);
        } else {
            assert_eq!(response.unwrap().message.text, "done");
            assert_eq!(sent.len(), 2);
        }
        assert!(sent.iter().all(|request| request == &sent[0]));
        let wire = String::from_utf8_lossy(&sent[0]);
        assert!(wire.contains("keep the original history"));
        assert!(!wire.contains("remote_compaction_v2"));
        assert!(!wire.contains("compaction_trigger"));
    }
}

#[test]
fn codex_context_refusals_before_output_can_trigger_compaction() {
    let fault = json!({"code":"context_length_exceeded","message":"prompt too long"});
    let failed = event(json!({"type":"response.failed","response":{"error":fault}}));
    for (status, body) in [
        (400, json!({"error":fault}).to_string()),
        (200, failed.clone()),
        (
            200,
            event(json!({"type":"response.metadata","metadata":{}})) + &failed,
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (address, handle, _) = server(vec![(status, body)]);
        let mut progress = Vec::new();
        let error = codex_fixture(&temp, &address)
            .complete(&Request::default(), &AtomicBool::new(false), &mut |event| {
                progress.push(event);
            })
            .unwrap_err();
        assert!(matches!(error.cause(), Error::ContextLimit(_)), "{error}");
        assert!(progress.is_empty(), "{progress:?}");
        assert_eq!(handle.join().unwrap().len(), 1);
    }
}

#[test]
fn codex_refusals_give_the_reason_the_service_put_in_detail() {
    let unsupported =
        "The 'gpt-old' model is not supported when using Codex with a ChatGPT account.";
    let long = "x".repeat(2049);
    for (detail, shown) in [
        (json!(unsupported), unsupported),
        (
            json!({"code":"deactivated_workspace"}),
            r#"{"code":"deactivated_workspace"}"#,
        ),
        (json!(long), "omitted (detail exceeds 2048 bytes)"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (address, handle, _) = server(vec![(400, json!({"detail":detail}).to_string())]);
        let error = codex_fixture(&temp, &address)
            .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
            .unwrap_err();
        assert!(
            error
                .to_string()
                .ends_with(&format!(": model request failed: {shown}")),
            "{error}"
        );
        assert_eq!(handle.join().unwrap().len(), 1);
    }
}

#[test]
fn codex_compresses_large_bodies_and_falls_back_when_refused() {
    let _compression = start_codex_compression_test();
    let temp = tempfile::tempdir().unwrap();
    let done = event(
        json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"done"}]}],"usage":{"input_tokens":1,"output_tokens":1}}}),
    );
    let encoding_refusal = || {
        (400, json!({"error":{"code":"unsupported_content_encoding","message":"unsupported Content-Encoding: zstd"}}).to_string())
    };
    let denied = || (403, json!({"error":{"message":"denied"}}).to_string());
    let (address, handle, _) = server(vec![
        (200, done.clone()),
        (
            400,
            json!({"error":{"code":"model_not_found","message":"invalid model"}}).to_string(),
        ),
        (200, done.clone()),
        (
            400,
            json!({"error":{"message":"malformed request"}}).to_string(),
        ),
        (200, done.clone()),
        // an encoding refusal followed by a failing plain request does not affect later calls.
        encoding_refusal(),
        denied(),
        (200, done.clone()),
        (400, "could not decompress the zstd request body".to_owned()),
        // transient failure of the plain request keeps later attempts plain.
        (503, json!({"error":{"message":"busy"}}).to_string()),
        (200, done.clone()),
        (200, done.clone()),
        // a 415 conclusively refuses the encoding before the plain retry.
        (415, json!({"error":{"message":"encoding"}}).to_string()),
        denied(),
        (200, done),
    ]);
    let provider = codex_fixture(&temp, &address);
    let request = Request {
        instructions: "a long instruction file ".repeat(4096),
        ..Request::default()
    };
    let call = |refused: bool, compresses: bool| {
        let before = codex::compression_attempts();
        let result = provider.complete(&request, &AtomicBool::new(false), &mut |_| {});
        assert_eq!(result.is_err(), refused, "{:?}", result.err());
        assert_eq!(
            codex::compression_attempts() - before,
            usize::from(compresses)
        );
    };
    codex::allow_compression();
    for (refused, compresses) in [
        (false, true),
        (true, true),
        (false, true),
        (true, true),
        (false, true),
        (true, true),
        (false, true),
        (false, true),
        (false, false),
    ] {
        call(refused, compresses);
    }
    codex::allow_compression();
    call(true, true);
    call(false, false);
    let sent: Vec<(bool, Value)> = handle
        .join()
        .unwrap()
        .iter()
        .map(|raw| {
            let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
            let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
            let zstd = head.contains("content-encoding: zstd");
            let body = if zstd {
                zstd::decode_all(&raw[split..]).unwrap()
            } else {
                raw[split..].to_vec()
            };
            (zstd, serde_json::from_slice(&body).unwrap())
        })
        .collect();
    assert_eq!(
        sent.iter().map(|(zstd, _)| *zstd).collect::<Vec<_>>(),
        [
            true, true, true, true, true, true, false, true, true, false, false, false, true,
            false, false
        ]
    );
    assert!(sent.iter().all(|(_, body)| body == &sent[0].1));
    assert_eq!(sent[0].1["instructions"], request.instructions);
}
fn checkpoint() -> String {
    event(
        json!({"type":"response.completed","response":{"output":[{"type":"compaction","encrypted_content":"checkpoint"}],"usage":{"input_tokens":10,"output_tokens":2}}}),
    )
}
#[test]
fn codex_compaction_retries_transient_failure() {
    let temp = tempfile::tempdir().unwrap();
    let (address, handle, count) = server(vec![
        (503, "{\"error\":{\"message\":\"busy\"}}".into()),
        (200, checkpoint()),
    ]);
    let result = codex_fixture(&temp, &address).compact(
        &Request::default(),
        &AtomicBool::new(false),
        &mut |_| {},
    );
    let requests = handle.join().unwrap();
    let response = result.unwrap();
    assert_eq!(count.load(Ordering::Acquire), 2);
    assert_eq!(requests.len(), 2);
    assert_eq!(response.stats.retries, 1);
    assert_eq!(
        response.message.replay.unwrap().items[0]["encrypted_content"],
        "checkpoint"
    );
}
#[test]
fn codex_compaction_exhausts_three_attempts_with_causal_error() {
    let temp = tempfile::tempdir().unwrap();
    let (address, handle, _) = server(vec![
        (503, "{\"error\":{\"message\":\"still busy\"}}".into());
        3
    ]);
    let error = codex_fixture(&temp, &address)
        .compact(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap_err();
    assert_eq!(handle.join().unwrap().len(), 3);
    assert!(error.to_string().contains("still busy"), "{error}");
}

#[test]
fn codex_compaction_discards_partial_checkpoint_and_accumulates_usage() {
    let temp = tempfile::tempdir().unwrap();
    let failed = event(
        json!({"type":"response.output_item.done","output_index":0,"item":{"type":"compaction","encrypted_content":"discard"}}),
    ) + &event(
        json!({"type":"response.failed","response":{"error":{"code":"server_is_overloaded","message":"busy","headers":{"Retry-After":"0"}},"usage":{"input_tokens":20,"output_tokens":3,"input_tokens_details":{"cached_tokens":12,"cache_write_tokens":4}}}}),
    );
    let (address, handle, _) = server(vec![(200, failed), (200, checkpoint())]);
    let response = codex_fixture(&temp, &address)
        .compact(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    assert_eq!(handle.join().unwrap().len(), 2);
    assert_eq!(response.usage.input_tokens, 30);
    assert_eq!(response.usage.output_tokens, 5);
    assert_eq!(response.usage.cached_input_tokens, 12);
    assert_eq!(response.usage.cache_write_tokens, 4);
    assert_eq!(
        response.message.replay.unwrap().items,
        vec![json!({"type":"compaction","encrypted_content":"checkpoint"})]
    );
}
#[test]
fn codex_compaction_single_attempt_and_malformed_checkpoint_are_terminal() {
    for (body, single_attempt) in [
        ("{\"error\":{\"message\":\"busy\"}}".into(), true),
        (
            event(
                json!({"type":"response.completed","response":{"output":[{"type":"compaction","encrypted_content":""}]}}),
            ),
            false,
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let status = if single_attempt { 503 } else { 200 };
        let (address, handle, _) = server(vec![(status, body)]);
        let error = codex_fixture(&temp, &address)
            .compact(
                &Request {
                    single_attempt,
                    ..Request::default()
                },
                &AtomicBool::new(false),
                &mut |_| {},
            )
            .unwrap_err();
        assert_eq!(handle.join().unwrap().len(), 1);
        assert!(if single_attempt {
            matches!(error.cause(), Error::Provider { status: 503, .. })
        } else {
            matches!(error.cause(), Error::Protocol(_))
        });
    }
}
#[test]
fn codex_streamed_context_error_redacts_credentials_and_keeps_request_id() {
    let temp = tempfile::tempdir().unwrap();
    let provider = codex_fixture(&temp, "http://127.0.0.1:1/responses");
    let auth: Value =
        serde_json::from_slice(&fs::read(temp.path().join("auth.json")).unwrap()).unwrap();
    let token = auth["tokens"]["access_token"].as_str().unwrap();
    let body = event(json!({"type":"response.output_text.delta","delta":"partial"}))
        + &event(
            json!({"type":"response.failed","request_id":"req-stream","response":{"error":{"code":"context_length_exceeded","message":format!("failed {token}"),"headers":{"Retry-After":"0"}}}}),
        );
    let (address, handle, _) = server(vec![(200, body)]);
    let mut progress = Vec::new();
    let error = provider
        .with_test_endpoint(&address)
        .unwrap()
        .complete(&Request::default(), &AtomicBool::new(false), &mut |event| {
            progress.push(event);
        })
        .unwrap_err();
    assert!(matches!(error.cause(), Error::Protocol(_)));
    assert_eq!(progress, [Progress::Text("partial".into())]);
    let text = error.to_string();
    assert!(!text.contains(token));
    assert!(text.contains("[redacted]"));
    assert!(text.contains("req-stream"));
    assert_eq!(handle.join().unwrap().len(), 1);
}

#[test]
fn codex_terminal_stream_failures_keep_header_request_ids() {
    for body in [
        event(
            json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}),
        ),
        event(
            json!({"type":"response.completed","response":{"output":[{"type":"function_call","call_id":"call","name":"read","arguments":"not-json"}]}}),
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let provider = codex_fixture(&temp, "http://127.0.0.1:1/responses");
        let auth: Value =
            serde_json::from_slice(&fs::read(temp.path().join("auth.json")).unwrap()).unwrap();
        let token = auth["tokens"]["access_token"].as_str().unwrap().to_owned();
        let id = format!("req-123-{token}");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/responses", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_request(&mut stream);
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nx-request-id: {id}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let error = provider
            .with_test_endpoint(&address)
            .unwrap()
            .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
            .unwrap_err();
        worker.join().unwrap();
        let message = error.to_string();
        assert!(message.contains("req-123"), "{message}");
        assert!(!message.contains(&token), "{message}");
        assert!(message.contains("[redacted]"), "{message}");
    }
}

/// A lost delta would truncate text or damage a tool's arguments.
#[test]
fn codex_retries_a_reply_with_an_unreadable_event() {
    let done = event(
        json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}]}}),
    );
    let delta = |text| event(json!({"type":"response.output_text.delta","delta":text}));
    let damaged = delta("a") + "data: not-json\n\n" + &delta("c");
    let damaged = damaged + &event(json!({"type":"response.completed","response":{}}));
    let temp = tempfile::tempdir().unwrap();
    let (address, handle, _) = server(vec![(200, damaged), (200, done)]);
    let response = codex_fixture(&temp, &address)
        .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    assert_eq!(response.message.text, "done");
    assert_eq!(response.stats.retries, 1);
    handle.join().unwrap();
}

#[test]
fn a_connection_that_sent_spends_an_attempt() {
    // it may have been billed: the fourth, which would succeed, never comes.
    let temp = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/responses", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for attempt in 1..=4 {
            let (mut stream, _) = listener.accept().unwrap();
            read_request(&mut stream);
            if attempt == 4 {
                reply(&mut stream, 200, &checkpoint());
            }
        }
    });
    let error = codex_fixture(&temp, &address)
        .compact(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap_err();
    assert!(matches!(error.cause(), Error::Transport(_)), "{error:?}");
    assert!(error.to_string().contains("after 3 attempts"), "{error}");
}

fn codex_capacity_failure(code: &str, hint: Option<&str>) -> String {
    let mut error = json!({"code":code,"message":"capacity unavailable"});
    if let Some(hint) = hint {
        error["headers"] = json!({"rEtRy-AfTeR":hint});
    }
    event(json!({"type":"response.failed","response":{"error":error}}))
}

#[test]
fn codex_stream_capacity_retries_only_on_server_advice() {
    for code in ["policy_capacity_unavailable", "server_is_overloaded"] {
        for hint in [Some("1"), None] {
            let temp = tempfile::tempdir().unwrap();
            let failed = event(json!({"type":"response.output_text.delta","delta":"discard"}))
                + &codex_capacity_failure(code, hint);
            let done = event(json!({"type":"response.output_text.delta","delta":"replacement"}))
                + &event(
                    json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"replacement"}]}]}}),
                );
            let (address, handle, _) = server(vec![(200, failed), (200, done)]);
            let mut progress = Vec::new();
            let result = codex_fixture(&temp, &address).complete(
                &Request::default(),
                &AtomicBool::new(false),
                &mut |event| progress.push(event),
            );
            if hint.is_some() {
                let response = result.unwrap();
                let second = Duration::from_secs(1);
                assert_eq!(response.message.text, "replacement");
                assert!(response.stats.retry_wait >= second);
                assert!(
                    matches!(
                        progress.as_slice(),
                        [Progress::Text(discarded), Progress::Retry { attempt: 2, delay, .. }, Progress::Text(replacement)]
                            if discarded == "discard" && *delay == second && replacement == "replacement"
                    ),
                    "{progress:?}"
                );
                let requests = handle.join().unwrap();
                assert_eq!(requests.len(), 2);
                assert_eq!(requests[0], requests[1]);
            } else {
                let error = result.unwrap_err();
                assert!(
                    matches!(error.cause(), Error::Provider { status: 0, code: got, .. } if got == code)
                );
                assert_eq!(progress, [Progress::Text("discard".into())]);
                assert_eq!(handle.join().unwrap().len(), 1);
            }
        }
    }
}

#[test]
fn codex_server_advice_wait_can_be_cancelled() {
    let temp = tempfile::tempdir().unwrap();
    let failed = codex_capacity_failure("policy_capacity_unavailable", Some("60"));
    let (address, handle, _) = server(vec![(200, failed)]);
    let cancel = AtomicBool::new(false);
    let (waiting, ahead) = std::sync::mpsc::sync_channel(1);
    let started = Instant::now();
    let error = std::thread::scope(|scope| {
        let cancel = &cancel;
        scope.spawn(move || {
            if ahead.recv_timeout(Duration::from_secs(2)).is_ok() {
                std::thread::sleep(Duration::from_millis(50));
                cancel.store(true, Ordering::Release);
            }
        });
        codex_fixture(&temp, &address)
            .complete(&Request::default(), cancel, &mut |event| {
                if let Progress::Retry { delay, .. } = event {
                    assert_eq!(delay, Duration::from_secs(60));
                    waiting.send(()).unwrap();
                }
            })
            .unwrap_err()
    });
    assert!(matches!(error.cause(), Error::Cancelled), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(handle.join().unwrap().len(), 1);
}

#[test]
fn codex_server_advice_still_has_an_attempt_cap() {
    let temp = tempfile::tempdir().unwrap();
    let failed = codex_capacity_failure("server_is_overloaded", Some("0"));
    let (address, handle, _) = server(vec![(200, failed); MAX_ATTEMPTS + 1]);
    let mut retries = 0;
    let error = codex_fixture(&temp, &address)
        .complete(&Request::default(), &AtomicBool::new(false), &mut |event| {
            if let Progress::Retry { delay, .. } = event {
                assert!(delay.is_zero(), "{delay:?}");
                retries += 1;
            }
        })
        .unwrap_err();
    assert!(matches!(error.cause(), Error::Provider { status: 0, .. }));
    assert_eq!(retries, MAX_ATTEMPTS - 1);
    assert_eq!(handle.join().unwrap().len(), MAX_ATTEMPTS);
}

#[test]
fn codex_symbolic_stream_failures_retry_after_output() {
    for code in [
        "server_error",
        "internal_server_error",
        "rate_limit_exceeded",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let failed = event(json!({"type":"response.output_text.delta","delta":"discard"}))
            + &event(
                json!({"type":"response.failed","response":{"error":{"code":code,"message":"temporary"}}}),
            );
        let done = event(
            json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}]}}),
        );
        let (address, handle, _) = server(vec![(200, failed), (200, done)]);
        let mut progress = Vec::new();
        let response = codex_fixture(&temp, &address)
            .complete(&Request::default(), &AtomicBool::new(false), &mut |p| {
                progress.push(p);
            })
            .unwrap();
        assert_eq!(response.message.text, "done");
        assert!(matches!(progress[1], Progress::Retry { attempt: 2, .. }));
        let requests = handle.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0], requests[1]);
    }
}

#[test]
fn codex_completion_retries_after_output() {
    let temp = tempfile::tempdir().unwrap();
    let body = event(json!({"type":"response.output_text.delta","delta":"started"}));
    let done = event(
        json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}]}}),
    );
    let (address, handle, _) = server(vec![(200, body), (200, done)]);
    let mut progress = Vec::new();
    let response = codex_fixture(&temp, &address)
        .complete(&Request::default(), &AtomicBool::new(false), &mut |p| {
            progress.push(p);
        })
        .unwrap();
    assert_eq!(response.message.text, "done");
    assert_eq!(response.stats.retries, 1);
    assert!(matches!(&progress[1], Progress::Retry { attempt: 2, .. }));
    let requests = handle.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
}
#[test]
fn codex_error_usage_is_counted_once_across_a_retry() {
    let temp = tempfile::tempdir().unwrap();
    let failed = event(
        json!({"type":"error","error":{"code":"server_error","message":"retry"},
        "usage":{"input_tokens":17,"output_tokens":9,
            "input_tokens_details":{"cached_tokens":4,"cache_write_tokens":2}}}),
    );
    let done = event(json!({"type":"response.completed","response":{
        "usage":{"input_tokens":8,"output_tokens":1,"input_tokens_details":{"cached_tokens":0}},
        "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}]}}));
    let (address, handle, _) = server(vec![(200, failed), (200, done)]);
    let response = codex_fixture(&temp, &address)
        .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    assert_eq!(handle.join().unwrap().len(), 2);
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
            write: false
        }
    );
}
#[test]
fn codex_reports_the_cache_count_of_the_attempt_that_answered() {
    let temp = tempfile::tempdir().unwrap();
    let cut = event(json!({"type":"response.output_text.delta","delta":"started"}));
    let done = event(
        json!({"type":"response.completed","response":{"usage":{"input_tokens":9,"input_tokens_details":{"cached_tokens":0}},
            "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}]}}),
    );
    let (address, handle, _) = server(vec![(200, cut), (200, done)]);
    let response = codex_fixture(&temp, &address)
        .complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    assert_eq!(response.stats.retries, 1);
    // a count of zero is a count; Codex counts no cache writes.
    assert_eq!(response.usage.cached_input_tokens, 0);
    assert_eq!(
        response.stats.cache.map(|cache| cache.reported),
        Some(CacheReported {
            read: true,
            write: false
        })
    );
    handle.join().unwrap();
}
#[test]
fn codex_reports_the_images_it_left_out_and_marks_no_breakpoints() {
    let temp = tempfile::tempdir().unwrap();
    let done = event(
        json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}]}}),
    );
    let (address, handle, _) = server(vec![(200, done)]);
    let request = Request {
        messages: vec![Arc::new(Message {
            role: "user".into(),
            attachments: (0..9)
                .map(|index| Attachment {
                    r#ref: index.to_string(),
                    name: format!("image{index}"),
                    mime: "image/png".into(),
                    size: 1,
                    ..Attachment::default()
                })
                .collect(),
            ..Message::default()
        })],
        blobs: Some(Arc::new(|_: &str| Ok(vec![1]))),
        ..Request::default()
    };
    let response = codex_fixture(&temp, &address)
        .complete(&request, &AtomicBool::new(false), &mut |_| {})
        .unwrap();
    assert_eq!(
        response.stats.cache,
        Some(Cache {
            reported: CacheReported::default(),
            images_left_out: 4,
            breakpoints: Breakpoints::Unmarked,
        })
    );
    let sent = handle.join().unwrap();
    let notes = String::from_utf8_lossy(&sent[0])
        .matches("is left out of this request")
        .count();
    assert_eq!(notes, 4);
}
#[test]
fn codex_idle_timeout_bounds_headers_stream_and_error_body() {
    let single = Request {
        single_attempt: true,
        ..Request::default()
    };
    for compact in [false, true] {
        for head in [
            "",
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 1000\r\n\r\n",
            "HTTP/1.1 503 Busy\r\nContent-Length: 1000\r\n\r\n",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = format!("http://{}/responses", listener.local_addr().unwrap());
            let handle = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                read_request(&mut stream);
                stream.write_all(head.as_bytes()).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                assert_eq!(stream.read(&mut [0]).unwrap(), 0);
            });
            let mut provider = codex_fixture(&temp, &address);
            provider.set_read_timeout(Duration::from_millis(100));
            let cancel = AtomicBool::new(false);
            let error = if compact {
                provider.compact(&single, &cancel, &mut |_| {})
            } else {
                provider.complete(&single, &cancel, &mut |_| {})
            }
            .unwrap_err();
            handle.join().unwrap();
            if head.contains("503") {
                // the stalled body ends at the timeout; the status decides.
                assert!(
                    matches!(error.cause(), Error::Provider { status: 503, .. }),
                    "{error:?}"
                );
            } else {
                assert!(matches!(error.cause(), Error::Transport(_)), "{error:?}");
                assert!(error.to_string().contains("timed out"), "{error}");
            }
        }
    }
}
/// A connection that never formed spends no attempt, and shows its retries.
#[test]
fn codex_compaction_shows_an_outage_past_its_attempts() {
    let temp = tempfile::tempdir().unwrap();
    let provider = codex_fixture(&temp, "http://127.0.0.1:1/responses");
    let cancel = AtomicBool::new(false);
    let mut retries = 0;
    let error = provider
        .compact(&Request::default(), &cancel, &mut |progress| {
            if matches!(progress, Progress::Retry { .. }) {
                retries += 1;
                cancel.store(retries == 4, Ordering::Release);
            }
        })
        .unwrap_err();
    assert!(matches!(error.cause(), Error::Cancelled), "{error:?}");
    assert_eq!(retries, 4);
}
#[test]
fn codex_read_timeout_resets_on_heartbeats() {
    let temp = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/responses", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        let body = checkpoint();
        let heartbeat = ": heartbeat\n\n";
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()+heartbeat.len()*30).unwrap();
        for _ in 0..30 {
            stream.write_all(heartbeat.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        stream.write_all(body.as_bytes()).unwrap();
    });
    let mut provider = codex_fixture(&temp, &address);
    provider.set_read_timeout(Duration::from_secs(1));
    let started = Instant::now();
    let response = provider
        .compact(
            &Request {
                single_attempt: true,
                ..Request::default()
            },
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
    handle.join().unwrap();
    assert!(started.elapsed() > Duration::from_secs(1));
    assert_eq!(response.stats.retries, 0);
    assert!(response.message.replay.is_some());
}
#[test]
fn codex_compaction_cancellation_interrupts_headers_stream_and_backoff() {
    for head in [
        "",
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 1000\r\n\r\n",
        "HTTP/1.1 503 Busy\r\nRetry-After: 10\r\nContent-Length: 0\r\n\r\n",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/responses", listener.local_addr().unwrap());
        let flag = Arc::new(AtomicBool::new(false));
        let set = flag.clone();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_request(&mut stream);
            stream.write_all(head.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            set.store(true, Ordering::Release);
            // an unfinished reply closes its connection; a whole one may stay
            // pooled for later requests, but no retry arrives on it.
            let complete = head.contains("Content-Length: 0");
            stream
                .set_read_timeout(Some(Duration::from_secs(if complete { 1 } else { 3 })))
                .unwrap();
            match stream.read(&mut [0]) {
                Ok(read) => assert_eq!(read, 0),
                Err(error) => assert!(
                    complete
                        && matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ),
                    "{error}"
                ),
            }
        });
        let provider = codex_fixture(&temp, &address);
        let started = Instant::now();
        let error = provider
            .compact(&Request::default(), &flag, &mut |_| {})
            .unwrap_err();
        assert!(matches!(error.cause(), Error::Cancelled), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(provider);
        handle.join().unwrap();
    }
}

#[test]
fn claude_passes_explicit_model_and_effort() {
    let temp = tempfile::tempdir().unwrap();
    let mut provider = script(
        &temp,
        r#"
printf '%s\n' "$@" > args
printf '%s\n' '{"type":"result","subtype":"success"}'
"#,
    );
    for (model, effort) in [
        ("claude-sonnet-5-5", "low"),
        ("claude-opus-5-5", "medium"),
        ("claude-haiku-5-5", "high"),
        ("claude-3-5-sonnet-20241022", "low"),
        ("claude-custom-1", "medium"),
    ] {
        provider.model = model.into();
        provider.effort = effort.into();
        provider
            .run(
                &Request::default(),
                temp.path(),
                &BTreeMap::new(),
                &AtomicBool::new(false),
                &mut ClaudeHost::default(),
            )
            .unwrap();
        let args = fs::read_to_string(temp.path().join("args")).unwrap();
        assert!(args.contains(&format!("--model\n{model}\n")), "{args}");
        assert!(args.contains(&format!("--effort\n{effort}\n")), "{args}");
    }
}

#[test]
fn claude_rejects_implicit_model_or_effort_before_spawning() {
    for (model, effort) in [
        ("default", "low"),
        ("sonnet", "low"),
        ("opus", "low"),
        ("haiku", "low"),
        ("fable", "low"),
        ("", "low"),
        ("claude-3-5-sonnet-latest", "low"),
        ("claude-sonnet-5-5-latest", "low"),
        ("claude-default-1", "low"),
        ("claude-sonnet-5-5", ""),
        ("claude-sonnet-5-5", "minimal"),
    ] {
        let provider = claude::Claude {
            executable: "/not/a/claude/executable".into(),
            model: model.into(),
            effort: effort.into(),
        };
        let error = provider
            .run(
                &Request::default(),
                std::path::Path::new("/"),
                &BTreeMap::new(),
                &AtomicBool::new(false),
                &mut ClaudeHost::default(),
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("select"), "{model}/{effort}: {error}");
        assert!(!error.contains("install claude"), "{error}");
    }
}

#[test]
fn instructions_too_long_for_a_command_do_not_read_as_a_missing_claude() {
    let start = |executable: &str, instructions: String| {
        let provider = claude::Claude {
            executable: executable.into(),
            model: "claude-sonnet-5-5".into(),
            effort: "low".into(),
        };
        provider
            .run(
                &Request {
                    instructions,
                    ..Request::default()
                },
                std::path::Path::new("/"),
                &BTreeMap::new(),
                &AtomicBool::new(false),
                &mut ClaudeHost::default(),
            )
            .unwrap_err()
            .to_string()
    };
    let error = start("/bin/sh", "x".repeat(4 << 20));
    assert!(error.contains("too long"), "{error}");
    assert!(!error.contains("install claude"), "{error}");
    let error = start("/not/a/claude/executable", String::new());
    assert!(error.contains("install claude"), "{error}");
}
