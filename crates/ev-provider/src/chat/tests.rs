use super::*;
use crate::Attachment;
#[test]
fn validation_input_cannot_trigger_compaction() {
    let body = json!({"detail":[{"msg":"invalid type","input":"context length"}]});
    let error = rejected(400, &body, None);
    assert!(
        matches!(error, Error::Provider { status: 400, .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains("invalid type"));
    assert!(!error.to_string().contains("context length"));
}
#[test]
fn validation_input_cannot_disable_breakpoints() {
    let body = json!({"detail":{
        "message":"invalid type","input":{"cache_control":"private text"}
    }});
    let error = rejected(422, &body, None);
    assert!(!refuses_breakpoints(&error), "{error:?}");
    assert!(error.to_string().contains("invalid type"));
    assert!(!error.to_string().contains("private text"));
}
fn marked(body: &Value) -> Vec<usize> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .filter(|(_, m)| m.to_string().contains("cache_control"))
        .map(|(i, _)| i)
        .collect()
}
#[test]
fn a_cached_image_note_tracks_the_available_tools() {
    struct Reader;
    impl crate::BlobReader for Reader {
        fn read(&self, _: &str) -> Result<Vec<u8>, Error> {
            Ok(vec![42])
        }
        fn can_reuse(&self, _: &str) -> bool {
            true
        }
    }
    let mut config = Config::new(
        "router".into(),
        "claude-sonnet-5".into(),
        "https://example.com/images".into(),
        Arc::new(|| Ok(String::new())),
    );
    config.cache_control = true;
    let chat = Chat::new(config).unwrap();
    let mut request = Request {
        messages: vec![Arc::new(Message {
            role: "user".into(),
            attachments: vec![Attachment {
                r#ref: "a".repeat(64),
                width: 8192,
                height: 100,
                mime: "image/png".into(),
                ..Attachment::default()
            }],
            ..Message::default()
        })],
        blobs: Some(Arc::new(Reader)),
        tools: vec![crate::ToolSpec {
            name: "view_artifact".into(),
            ..crate::ToolSpec::default()
        }],
        ..Request::default()
    };
    let note = |request: &Request| {
        let wire = chat.encode(request, false).unwrap();
        let body: Value = serde_json::from_slice(&wire).unwrap();
        body["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(note(&request).contains("view_artifact"));
    request.tools.clear();
    assert!(!note(&request).contains("view_artifact"));
}
#[test]
fn a_missing_image_changes_the_last_breakpoint_and_drops_the_cached_bytes() {
    let chat = Chat::new(Config::new(
        "router".into(),
        "claude-sonnet-5".into(),
        "https://example.com/images".into(),
        Arc::new(|| Ok(String::new())),
    ))
    .unwrap();
    let reader: Arc<dyn crate::BlobReader> = Arc::new(|_: &str| Ok(vec![42]));
    for caption in ["", "look"] {
        let image = Arc::new(Message {
            role: "user".into(),
            text: caption.into(),
            attachments: vec![Attachment {
                r#ref: "a".repeat(64),
                name: "private".into(),
                mime: "image/png".into(),
                size: 1,
                ..Attachment::default()
            }],
            ..Message::default()
        });
        let later = Arc::new(Message {
            role: "user".into(),
            text: "later".into(),
            ..Message::default()
        });
        let mut request = Request {
            messages: vec![image, later.clone()],
            blobs: Some(reader.clone()),
            ..Request::default()
        };
        let encode = |request: &Request| {
            let bytes = chat.encode(request, true).unwrap();
            assert_eq!(
                bytes,
                chat.encode_with(
                    request,
                    &mut Sent {
                        breakpoints: true,
                        ..Sent::default()
                    }
                )
                .unwrap()
            );
            serde_json::from_slice::<Value>(&bytes).unwrap()
        };
        assert_eq!(marked(&encode(&request)), [1]);
        assert!(crate::lock(&chat.sent).messages[0].is_some());
        request.messages.pop();
        request.blobs = None;
        let missing = encode(&request);
        assert_eq!(marked(&missing), [0]);
        assert!(missing.to_string().contains("no longer available"));
        assert!(crate::lock(&chat.sent).messages[0].is_none());
        request.messages.push(later);
        assert_eq!(marked(&encode(&request)), [1]);
    }
}

#[test]
fn breakpoints_mark_the_system_the_end_and_where_the_last_request_ended() {
    let message = |role: &str, text: &str| Message {
        role: role.into(),
        text: text.into(),
        ..Message::default()
    };
    let call = Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: "c".into(),
            name: "t".into(),
            arguments: json!({}),
        }],
        ..Message::default()
    };
    let mut tool = message("tool", "result");
    tool.tool_call_id = "c".into();
    let request = Request {
        instructions: "system".into(),
        messages: [message("user", "first"), call, tool].map(Arc::new).into(),
        ..Request::default()
    };
    let mut config = Config::new(
        "router".into(),
        "claude-sonnet-5".into(),
        "https://example.com/v1/chat/completions".into(),
        Arc::new(|| Ok(String::new())),
    );
    let plain = Chat::new(config.clone()).unwrap().body(&request).unwrap();
    assert!(!plain.to_string().contains("cache_control"));
    assert_eq!(plain["messages"][3]["content"], "result");
    config.cache_control = true;
    let body = Chat::new(config).unwrap().body(&request).unwrap();
    // the system, the tool result at the end, and the user input the
    // request before ended with; the assistant call has no text.
    assert_eq!(marked(&body), [0, 1, 3]);
    assert_eq!(
        body["messages"][3]["content"],
        json!([{"type":"text","text":"result","cache_control":{"type":"ephemeral"}}])
    );
    assert_eq!(body["messages"][2]["content"], Value::Null);
    let mut many = request.clone();
    for _ in 0..10 {
        many.messages.push(Arc::new(message("user", "more")));
    }
    let body = Chat::new(Config {
        cache_control: true,
        ..Config::new(
            "router".into(),
            "claude-sonnet-5".into(),
            "https://example.com/v1/chat/completions".into(),
            Arc::new(|| Ok(String::new())),
        )
    })
    .unwrap()
    .body(&many)
    .unwrap();
    assert!(marked(&body).len() <= 4);
}
#[test]
fn an_explicit_first_system_message_gets_the_system_breakpoint() {
    let (chat, _) = adapters();
    let mut request = Request {
        messages: ["system", "user"]
            .map(|role| {
                Arc::new(Message {
                    role: role.into(),
                    text: role.into(),
                    ..Message::default()
                })
            })
            .into(),
        ..Request::default()
    };
    // an instruction inserts its own system message. adding or removing
    // it changes the mark on the otherwise identical first message.
    for instructions in ["", "instruction", "", ""] {
        request.instructions = instructions.into();
        let bytes = chat.encode(&request, true).unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let last = if instructions.is_empty() { 1 } else { 2 };
        assert_eq!(marked(&body), [0, last]);
        assert_eq!(bytes, adapters().0.encode(&request, true).unwrap());
    }
}

#[test]
fn encoding_reuses_only_equal_messages_and_matches_a_first_call() {
    let text = |role: &str, text: &str| Message {
        role: role.into(),
        text: text.into(),
        ..Message::default()
    };
    let image = |name: &str| Attachment {
        r#ref: "0".repeat(64),
        name: name.into(),
        mime: "image/png".into(),
        size: 1,
        ..Attachment::default()
    };
    let call = Message {
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "shell".into(),
            arguments: json!({"command":"ls","é":"\u{0}"}),
        }],
        replay: Some(Replay {
            provider: "router".into(),
            model: "claude-sonnet-5".into(),
            items: vec![json!({"reasoning":"why"})],
            ..Replay::default()
        }),
        ..text("assistant", "")
    };
    let result = Message {
        tool_call_id: "c1".into(),
        ..text("tool", "one\n\"two\"")
    };
    let mut config = Config::new(
        "router".into(),
        "claude-sonnet-5".into(),
        "https://example.com/encoding".into(),
        Arc::new(|| Ok(String::new())),
    );
    config.cache_control = true;
    let chat = Chat::new(config).unwrap();
    let check = |request: &Request| {
        for breakpoints in [true, true, false, false, true] {
            let first = chat.encode_with(
                request,
                &mut Sent {
                    breakpoints,
                    ..Sent::default()
                },
            );
            assert_eq!(
                String::from_utf8(chat.encode(request, breakpoints).unwrap()).unwrap(),
                String::from_utf8(first.unwrap()).unwrap()
            );
        }
    };
    let mut request = Request {
        instructions: "be brief".into(),
        blobs: Some(Arc::new(|_: &str| Ok(vec![42]))),
        ..Request::default()
    };
    check(&request);
    request.messages.push(Arc::new(text("user", "hello")));
    check(&request);
    // a breakpoint moves off each result as the next ones arrive.
    for n in 0..4 {
        request.messages.push(Arc::new(call.clone()));
        for _ in 0..n {
            request.messages.push(Arc::new(result.clone()));
        }
        check(&request);
    }
    let sent = crate::lock(&chat.sent);
    assert!(
        sent.messages[..request.messages.len() - 5]
            .iter()
            .all(Option::is_some)
    );
    drop(sent);
    // a message changes in place, then every later one shifts.
    Arc::make_mut(&mut request.messages[0]).text = "hallo".into();
    check(&request);
    Arc::make_mut(&mut request.messages[1]).tool_calls[0].arguments = json!({});
    check(&request);
    request.messages.remove(0);
    check(&request);
    // a tool's images follow its group, and enough of them age the first.
    for n in 0..9 {
        request.messages.push(Arc::new(Message {
            attachments: vec![image(&format!("i{n}"))],
            ..result.clone()
        }));
        request.messages.push(Arc::new(text("user", "")));
        check(&request);
    }
    request.instructions.clear();
    request.max_output_tokens = Some(64);
    check(&request);
    request.messages.truncate(2);
    check(&request);
}
fn adapters() -> (Chat, crate::codex::Codex) {
    let chat = Chat::new(Config::new(
        "router".into(),
        "claude-sonnet-5".into(),
        "https://example.com/tools".into(),
        Arc::new(|| Ok(String::new())),
    ))
    .unwrap();
    let codex = crate::codex::Codex::new(crate::codex::Config {
        model: "gpt-test".into(),
        effort: "high".into(),
        home: "/none".into(),
        codex_home: "/none".into(),
        version: "test".into(),
    })
    .unwrap();
    (chat, codex)
}
/// Tools are written from the request itself, as the `Value` that both
/// adapters used to build is.
#[test]
fn tools_are_encoded_as_a_value_is() {
    let schema = json!({
        "type":"object","required":["é"],
        "properties":{"é":{"type":"string","description":"\"\n\u{0}"},"b":{"enum":[1,2.5,null]}},
    });
    let offered = json!([
        {"name":"read","description":"Reads\na \"file\"","parameters":schema},
        {"name":"empty","description":"","parameters":{}},
    ]);
    let mut request = Request {
        tools: serde_json::from_value(offered).unwrap(),
        ..Request::default()
    };
    let (chat, codex) = adapters();
    let expected = [
        json!([
            {"type":"function","function":{"name":"read","description":"Reads\na \"file\"","parameters":schema}},
            {"type":"function","function":{"name":"empty","description":"","parameters":{}}},
        ]),
        json!([
            {"type":"function","name":"read","description":"Reads\na \"file\"","parameters":schema,"strict":false},
            {"type":"function","name":"empty","description":"","parameters":{},"strict":false},
        ]),
    ];
    let bodies = [chat.encode(&request, false), codex.encode(&request, false)];
    for (body, tools) in bodies.into_iter().zip(expected) {
        let body = String::from_utf8(body.unwrap()).unwrap();
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["tools"], tools);
        assert_eq!(body, value.to_string());
    }
    request.tools.clear();
    assert_eq!(chat.body(&request).unwrap()["tools"], json!([]));
    assert_eq!(codex.body(&request).unwrap()["tools"], json!([]));
}
/// An adapter keeps what it sent of the history, never the tools: each
/// call offers those of its own request, however the last one differed.
#[test]
fn a_later_call_offers_only_its_own_tools() {
    let tools = |tools: Value| serde_json::from_value(tools).unwrap();
    let old = json!({"name":"read","description":"old","parameters":{"scope":"wide"}});
    let new = json!({"name":"read","description":"new","parameters":{"scope":"narrow"}});
    let revoked = json!({"name":"revoked","description":"gone","parameters":{}});
    let (chat, codex) = adapters();
    let mut request = Request {
        messages: vec![
            Message {
                role: "user".into(),
                text: "hello".into(),
                ..Message::default()
            }
            .into(),
        ],
        ..Request::default()
    };
    for offered in [
        json!([old, revoked]),
        json!([new]),
        json!([]),
        json!([revoked, new]),
        json!([old]),
    ] {
        request.tools = tools(offered.clone());
        let bodies = [
            chat.encode(&request, false).unwrap(),
            chat.encode(&request, true).unwrap(),
            codex.encode(&request, false).unwrap(),
            codex.encode(&request, true).unwrap(),
        ];
        for (body, function) in bodies.iter().zip([true, true, false, false]) {
            let body: Value = serde_json::from_slice(body).unwrap();
            let sent: Vec<_> = body["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| if function { &tool["function"] } else { tool })
                .map(|tool| json!({"name":tool["name"],"description":tool["description"],"parameters":tool["parameters"]}))
                .collect();
            assert_eq!(json!(sent), offered);
            for word in ["revoked", "old", "wide", "new", "narrow"] {
                let names = |value: &Value| value.to_string().contains(word);
                assert_eq!(names(&body), names(&offered), "{word}: {offered}");
            }
        }
    }
}
#[test]
fn only_anthropic_chat_models_mark_breakpoints() {
    assert!(crate::caches_by_breakpoint(
        "openrouter",
        "anthropic/claude-opus-5.5"
    ));
    assert!(crate::caches_by_breakpoint("router", "claude-sonnet-5"));
    assert!(crate::caches_by_breakpoint("router", "Heavy"));
    for tier in ["Smart", "Fast"] {
        assert!(!crate::caches_by_breakpoint("router", tier));
    }
    assert!(!crate::caches_by_breakpoint("openrouter", "Heavy"));
    assert!(!crate::caches_by_breakpoint(
        "openrouter",
        "openai/gpt-6.1-sol"
    ));
    assert!(!crate::caches_by_breakpoint("router", "zai-org/GLM-5.3"));
    assert!(!crate::caches_by_breakpoint("chat", "claude-sonnet-5"));
}
#[allow(clippy::needless_pass_by_value)] // test builders consume inline fixture values.
fn chunk(delta: Value, finish: Value) -> Value {
    json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
}
#[test]
fn streamed_tool_fragments_and_reasoning_replay_round_trip() {
    let mut progress = Vec::new();
    let mut cb = |p| progress.push(p);
    let mut state = Stream::new("fixture", "m", &mut cb, Instant::now());
    for event in [
        chunk(json!({"reasoning":"hidden"}), Value::Null),
        chunk(
            json!({"tool_calls":[{"index":0,"id":"call","type":"function","function":{"name":"re","arguments":"{\"a\":"}}]}),
            Value::Null,
        ),
        chunk(
            json!({"tool_calls":[{"index":0,"function":{"name":"ad","arguments":"1}"}}]}),
            json!("tool_calls"),
        ),
        json!({"choices":[],"usage":{"prompt_tokens":4,"completion_tokens":2,"cost":0.1}}),
    ] {
        state.consume(&serde_json::to_vec(&event).unwrap()).unwrap();
    }
    assert!(state.consume(b"[DONE]").unwrap());
    let response = state.into_response().unwrap();
    assert_eq!(response.message.tool_calls[0].name, "read");
    assert_eq!(response.message.tool_calls[0].arguments, json!({"a":1}));
    assert_eq!(
        response.message.replay.unwrap().items[0]["reasoning"],
        "hidden"
    );
    assert_eq!(response.usage.input_tokens, 4);
    assert_eq!(
        progress,
        vec![Progress::Thinking, Progress::Reasoning("hidden".into())]
    );
}
#[test]
fn split_usage_updates_keep_missing_fields_and_replace_explicit_zero() {
    let mut progress = |_| {};
    let mut state = Stream::new("fixture", "m", &mut progress, Instant::now());
    let first = json!({"prompt_tokens":100,"completion_tokens":5,
        "prompt_tokens_details":{"cached_tokens":80,"cache_write_tokens":4},
        "completion_tokens_details":{"reasoning_tokens":3},"cost":0.25});
    state.record_usage(&first).unwrap();
    state.record_usage(&first).unwrap();
    state.record_usage(&json!({"completion_tokens":6})).unwrap();
    assert_eq!(
        (state.usage.input_tokens, state.usage.output_tokens),
        (100, 6)
    );
    assert_eq!(
        (
            state.usage.cached_input_tokens,
            state.usage.cache_write_tokens
        ),
        (80, 4)
    );
    assert_eq!(
        (state.usage.reasoning_tokens, state.usage.cost_usd),
        (3, 0.25)
    );
    assert_eq!((state.reported.read, state.reported.write), (true, true));
    state
        .record_usage(&json!({"prompt_tokens":0,"completion_tokens":0,
        "prompt_tokens_details":{"cached_tokens":0,"cache_write_tokens":0},
        "completion_tokens_details":{"reasoning_tokens":0},"cost":0}))
        .unwrap();
    assert_eq!(state.usage, Usage::default());
    assert_eq!((state.reported.read, state.reported.write), (true, true));
}
#[test]
fn a_usage_says_whether_it_counted_the_cache() {
    let read = |usage: Value| {
        let mut progress = |_| {};
        let mut state = Stream::new("fixture", "m", &mut progress, Instant::now());
        state.record_usage(&usage).unwrap();
        let counts = (
            state.usage.cached_input_tokens,
            state.usage.cache_write_tokens,
        );
        (counts, (state.reported.read, state.reported.write))
    };
    for (usage, counts, reported) in [
        // no count, an empty or null one: nothing reported.
        (json!({"prompt_tokens":7}), (0, 0), (false, false)),
        (
            json!({"prompt_tokens":7,"prompt_tokens_details":{}}),
            (0, 0),
            (false, false),
        ),
        (
            json!({"prompt_tokens":7,"prompt_tokens_details":{"cached_tokens":null},
                "cache_read_input_tokens":null}),
            (0, 0),
            (false, false),
        ),
        // a zero is a count.
        (
            json!({"prompt_tokens":7,"prompt_tokens_details":{"cached_tokens":0}}),
            (0, 0),
            (true, false),
        ),
        (
            json!({"prompt_tokens":7,"prompt_tokens_details":{"cached_tokens":0,"cache_write_tokens":0}}),
            (0, 0),
            (true, true),
        ),
        (
            json!({"prompt_tokens":7,"prompt_tokens_details":{"cached_tokens":3,"cache_write_tokens":4}}),
            (3, 4),
            (true, true),
        ),
        // Anthropic's own names, beside the details.
        (
            json!({"prompt_tokens":7,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}),
            (0, 0),
            (true, true),
        ),
        (
            json!({"prompt_tokens":7,"cache_creation_input_tokens":4}),
            (0, 4),
            (false, true),
        ),
        // a zero in the details gives way to the other count.
        (
            json!({"prompt_tokens":7,"prompt_tokens_details":{"cached_tokens":0},
                "cache_read_input_tokens":3}),
            (3, 0),
            (true, false),
        ),
    ] {
        assert_eq!(read(usage.clone()), (counts, reported), "{usage}");
    }
    // a later usage of the same answer without a count keeps the one
    // before; one with a count replaces it.
    let mut progress = |_| {};
    let mut state = Stream::new("fixture", "m", &mut progress, Instant::now());
    for usage in [
        json!({"prompt_tokens":7,"prompt_tokens_details":{"cached_tokens":3,"cache_write_tokens":0}}),
        json!({"prompt_tokens":7,"completion_tokens":5}),
    ] {
        state.record_usage(&usage).unwrap();
    }
    assert_eq!(
        (
            state.usage.cached_input_tokens,
            state.usage.cache_write_tokens
        ),
        (3, 0)
    );
    assert_eq!(
        (state.usage.input_tokens, state.usage.output_tokens),
        (7, 5)
    );
    assert_eq!((state.reported.read, state.reported.write), (true, true));
    state
        .record_usage(&json!({"prompt_tokens":7,"cache_read_input_tokens":0}))
        .unwrap();
    assert_eq!(
        (
            state.usage.cached_input_tokens,
            state.usage.cache_write_tokens
        ),
        (0, 0)
    );
    assert_eq!((state.reported.read, state.reported.write), (true, true));
    // a stream without a usage reported nothing.
    let mut progress = |_| {};
    let state = Stream::new("fixture", "m", &mut progress, Instant::now());
    assert_eq!(state.reported, CacheReported::default());
}
#[test]
fn terminal_response_transfers_owned_buffers_in_tool_index_order() {
    for (reasoning, reasoning_content) in [("", ""), ("", "detail"), ("hidden", "detail")] {
        let mut progress = Vec::new();
        let mut cb = |p| progress.push(p);
        let mut state = Stream::new("fixture", "m", &mut cb, Instant::now());
        for event in [
            chunk(
                json!({"content":"hé","refusal":"!","reasoning":reasoning,"reasoning_content":reasoning_content,
                    "tool_calls":[{"index":9,"id":"higher","function":{"name":"wr","arguments":"{\"nested\":"}},
                        {"index":2,"id":"lower","function":{"name":"re","arguments":"{\"values\":[1,"}}]}),
                Value::Null,
            ),
            chunk(
                json!({"tool_calls":[{"index":9,"function":{"name":"ite","arguments":"{\"ok\":true}}"}},
                    {"index":2,"function":{"name":"ad","arguments":"null]}"}}]}),
                json!("tool_calls"),
            ),
            json!({"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":5,
                "prompt_tokens_details":{"cached_tokens":3,"cache_write_tokens":4},"completion_tokens_details":{"reasoning_tokens":2},"cost":0.25}}),
        ] {
            state.consume(&serde_json::to_vec(&event).unwrap()).unwrap();
        }
        state.consume(b"[DONE]").unwrap();
        let identity = |text: &String| (text.as_ptr(), text.len(), text.capacity());
        let text_buffer = identity(&state.text);
        let call_buffers: Vec<_> = state
            .calls
            .values()
            .map(|call| (identity(&call.id), identity(&call.name)))
            .collect();
        let first_output = state.first.unwrap();
        let response = state.into_response().unwrap();
        assert_eq!(
            response.message,
            Message {
                role: "assistant".into(),
                text: "hé!".into(),
                tool_calls: vec![
                    ToolCall {
                        id: "lower".into(),
                        name: "read".into(),
                        arguments: json!({"values":[1,null]})
                    },
                    ToolCall {
                        id: "higher".into(),
                        name: "write".into(),
                        arguments: json!({"nested":{"ok":true}})
                    },
                ],
                replay: (!reasoning.is_empty() || !reasoning_content.is_empty()).then(|| Replay {
                    provider: "fixture".into(),
                    model: "m".into(),
                    items: vec![
                        json!({"reasoning":reasoning,"reasoning_content":reasoning_content})
                    ],
                    ..Replay::default()
                }),
                ..Message::default()
            }
        );
        assert_eq!(
            response.usage,
            Usage {
                input_tokens: 7,
                output_tokens: 5,
                cached_input_tokens: 3,
                cache_write_tokens: 4,
                reasoning_tokens: 2,
                cost_usd: 0.25
            }
        );
        assert_eq!(response.stats.first_output, first_output);
        assert_eq!(response.stats.retries, 0);
        assert_eq!(response.stats.retry_wait, Duration::ZERO);
        assert_eq!(identity(&response.message.text), text_buffer);
        for (call, buffers) in response.message.tool_calls.iter().zip(call_buffers) {
            assert_eq!((identity(&call.id), identity(&call.name)), buffers);
        }
        cb(Progress::Text("reused".into()));
        let mut expected = Vec::new();
        if !reasoning.is_empty() || !reasoning_content.is_empty() {
            expected.push(Progress::Thinking);
            expected.push(Progress::Reasoning(
                if reasoning_content.is_empty() {
                    reasoning
                } else {
                    reasoning_content
                }
                .into(),
            ));
        }
        expected.extend([
            Progress::Text("hé!".into()),
            Progress::Text("reused".into()),
        ]);
        assert_eq!(progress, expected);
    }
}
#[test]
fn terminal_conversion_requires_done_and_releases_callback() {
    let mut progress = Vec::new();
    let mut callback = |p| progress.push(p);
    let state = Stream::new("fixture", "m", &mut callback, Instant::now());
    assert!(
        matches!(state.into_response(), Err(Error::Protocol(message))
        if message == "chat stream has no DONE marker")
    );
    callback(Progress::Text("reused".into()));
    assert_eq!(progress, vec![Progress::Text("reused".into())]);
}
#[test]
fn configured_output_default_leaves_room_for_reasoning_and_explicit_caps_win() {
    let mut config = Config::new(
        "ai-model-router".into(),
        "Heavy".into(),
        "https://example.com/v1/chat/completions".into(),
        Arc::new(|| Ok(String::new())),
    );
    let plain = Chat::new(config.clone()).unwrap();
    assert!(
        plain
            .body(&Request::default())
            .unwrap()
            .get("max_completion_tokens")
            .is_none()
    );
    config.default_output_tokens = Some(128_000);
    let provider = Chat::new(config).unwrap();
    assert_eq!(
        provider.body(&Request::default()).unwrap()["max_completion_tokens"],
        128_000
    );
    let request = Request {
        max_output_tokens: Some(4096),
        ..Request::default()
    };
    assert_eq!(
        provider.body(&request).unwrap()["max_completion_tokens"],
        4096
    );
    let invalid = Request {
        max_output_tokens: Some(0),
        ..Request::default()
    };
    assert!(provider.body(&invalid).is_err());
}

#[test]
fn router_tier_output_defaults_match_the_factory_policy() {
    for (adapter, model, expected) in [
        ("router", "Heavy", Some(128_000)),
        ("router", "Smart", Some(131_072)),
        ("router", "Fast", Some(131_072)),
        ("router", "claude-opus-5-5", None),
        ("router", "custom", None),
        ("openrouter", "Heavy", None),
        ("chat", "Smart", None),
    ] {
        let mut config = Config::new(
            adapter.into(),
            model.into(),
            "https://example.com/v1/chat/completions".into(),
            Arc::new(|| Ok(String::new())),
        );
        config.default_output_tokens = crate::default_output_tokens(adapter, model);
        assert_eq!(config.default_output_tokens, expected, "{adapter}/{model}");
        let provider = Chat::new(config).unwrap();
        let body = provider.body(&Request::default()).unwrap();
        assert_eq!(
            body.get("max_completion_tokens").and_then(Value::as_u64),
            expected.map(u64::from),
            "{adapter}/{model}"
        );
        let capped = Request {
            max_output_tokens: Some(4096),
            ..Request::default()
        };
        assert_eq!(
            provider.body(&capped).unwrap()["max_completion_tokens"],
            4096
        );
    }
}

#[test]
fn terminal_errors_distinguish_output_limit_and_incomplete_calls() {
    for (finish, calls, expected) in [
        (
            "length",
            false,
            "chat completion reached its output token limit",
        ),
        (
            "stop",
            true,
            "chat completion stopped with unfinished tool calls",
        ),
        (
            "tool_calls",
            false,
            "chat completion finished tool calls without any calls",
        ),
        (
            "content_filter",
            false,
            "chat completion was blocked by a content filter",
        ),
        ("", false, "chat completion has no usable finish reason"),
        (
            "secret-fixture",
            false,
            "chat completion has no usable finish reason",
        ),
    ] {
        let mut callback = |_| {};
        let mut stream = Stream::new("p", "m", &mut callback, Instant::now());
        let delta = if calls {
            json!({"tool_calls":[{"index":0,"id":"c","function":{"name":"tool"}}]})
        } else {
            json!({})
        };
        stream
            .consume(&serde_json::to_vec(&chunk(delta, json!(finish))).unwrap())
            .unwrap();
        let error = stream.consume(b"[DONE]").unwrap_err();
        assert_eq!(error.to_string(), expected);
    }
}

#[test]
fn terminal_tool_arguments_must_be_complete_objects() {
    for arguments in ["[]", "{\"path\":"] {
        let mut cb = |_| {};
        let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
        let event = chunk(
            json!({"tool_calls":[{"index":0,"id":"c","function":{"name":"tool","arguments":arguments}}]}),
            json!("tool_calls"),
        );
        stream
            .consume(&serde_json::to_vec(&event).unwrap())
            .unwrap();
        assert_eq!(
            stream.consume(b"[DONE]").unwrap_err().to_string(),
            "chat tool arguments must be a JSON object",
            "{arguments}"
        );
    }
}
#[test]
fn calls_as_gemini_streams_them_have_no_index_and_end_with_stop() {
    let call = |id: &str, path: &str| json!({"id":id,"type":"function","function":{"name":"read","arguments":json!({"path":path}).to_string()}});
    for deltas in [
        vec![json!({"tool_calls":[call("a", "one"), call("b", "two")]})],
        // a resumes after b starts. both paths would still parse if the
        // anonymous fragment silently went to the wrong call.
        vec![
            json!({"tool_calls":[{"id":"a","function":{"name":"read","arguments":"{\"path\":\""}}]}),
            json!({"tool_calls":[{"id":"b","function":{"name":"read","arguments":"{\"path\":\"two"}}]}),
            json!({"tool_calls":[{"id":"a","function":{"arguments":"o"}}]}),
            json!({"tool_calls":[{"function":{"arguments":"ne"}}]}),
            json!({"tool_calls":[{"id":"a","function":{"arguments":"\"}"}}]}),
            json!({"tool_calls":[{"id":"b","function":{"arguments":"\"}"}}]}),
        ],
        vec![
            json!({"tool_calls":[call("a", "one")]}),
            json!({"tool_calls":[call("b", "two")]}),
        ],
        // a piece belongs to the call that its ID names, or to the last.
        vec![
            json!({"tool_calls":[{"id":"a","function":{"name":"read","arguments":"{\"path\":"}}]}),
            json!({"tool_calls":[{"function":{"arguments":"\"o"}}]}),
            json!({"tool_calls":[{"id":"a","function":{"arguments":"ne\"}"}}, call("b", "two")]}),
        ],
    ] {
        let mut cb = |_| {};
        let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
        for delta in deltas {
            let event = chunk(delta, Value::Null);
            stream
                .consume(&serde_json::to_vec(&event).unwrap())
                .unwrap();
        }
        let end = chunk(json!({}), json!("stop"));
        stream.consume(&serde_json::to_vec(&end).unwrap()).unwrap();
        assert!(stream.consume(b"[DONE]").unwrap());
        let calls = stream.into_response().unwrap().message.tool_calls;
        let calls: Vec<_> = calls
            .iter()
            .map(|call| (call.id.as_str(), call.arguments["path"].as_str().unwrap()))
            .collect();
        assert_eq!(calls, [("a", "one"), ("b", "two")]);
    }
}
#[test]
fn a_first_piece_without_index_or_id_and_an_odd_index_are_rejected() {
    for call in [
        json!({"function":{"name":"read","arguments":"{}"}}),
        json!({"index":"0","id":"a","function":{"name":"read"}}),
        json!({"index":-1,"id":"a","function":{"name":"read"}}),
    ] {
        let mut cb = |_| {};
        let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
        assert!(stream.record_call(&call).is_err(), "accepted {call}");
    }
}
#[test]
fn a_used_up_daily_quota_is_not_called_a_rate_limit() {
    let body = json!([{"error":{"code":429,"message":"You exceeded your current quota","details":[{
        "@type":"type.googleapis.com/google.rpc.QuotaFailure",
        "violations":[{"quotaId":"GenerateRequestsPerDayPerProjectPerModel-FreeTier"}],
    }]}}]);
    let error = rejected(429, &body, None).to_string();
    assert!(error.contains("a daily quota is used up"), "{error}");
    assert!(!error.contains("wait, then retry"), "{error}");
}
#[test]
fn a_call_with_non_string_arguments_is_rejected() {
    for arguments in [json!({"path":"fixture"}), json!([]), json!(0)] {
        let mut cb = |_| {};
        let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
        let event = chunk(
            json!({"tool_calls":[{"index":0,"id":"c","function":{"name":"read","arguments":arguments}}]}),
            json!("tool_calls"),
        );
        assert!(
            matches!(
                stream.consume(&serde_json::to_vec(&event).unwrap()),
                Err(Error::Protocol(message)) if message == "chat tool argument fragments must be strings"
            ),
            "accepted {arguments}"
        );
    }
}
#[test]
fn a_call_without_arguments_has_an_empty_object() {
    for arguments in [json!(""), json!(" "), Value::Null] {
        let mut cb = |_| {};
        let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
        let event = chunk(
            json!({"tool_calls":[{"index":0,"id":"c","function":{"name":"get_goal","arguments":arguments}}]}),
            json!("tool_calls"),
        );
        stream
            .consume(&serde_json::to_vec(&event).unwrap())
            .unwrap();
        assert!(stream.consume(b"[DONE]").unwrap(), "{arguments}");
        let message = stream.into_response().unwrap().message;
        assert_eq!(message.tool_calls[0].arguments, json!({}), "{arguments}");
    }
}
#[test]
fn an_answer_in_typed_parts_arrives_whole() {
    let thinking = |text: &str| json!({"type":"thinking","thinking":[{"type":"text","text":text}]});
    let mut seen = Vec::new();
    let mut cb = |progress| seen.push(progress);
    let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
    for delta in [
        json!({"role":"assistant","content":""}),
        json!({"content":[thinking("why")]}),
        json!({"content":[thinking("."), {"type":"text","text":"The "}]}),
        json!({"content":"answer"}),
        json!({"content":[{"type":"text","text":"."},{"type":"later"}]}),
    ] {
        let event = chunk(delta, Value::Null);
        stream
            .consume(&serde_json::to_vec(&event).unwrap())
            .unwrap();
    }
    let end = chunk(json!({}), json!("stop"));
    stream.consume(&serde_json::to_vec(&end).unwrap()).unwrap();
    stream.consume(b"[DONE]").unwrap();
    let message = stream.into_response().unwrap().message;
    assert_eq!(message.text, "The answer.");
    assert!(message.replay.is_none());
    assert_eq!(
        seen,
        [
            Progress::Thinking,
            Progress::Reasoning("why".into()),
            Progress::Reasoning(".".into()),
            Progress::Text("The ".into()),
            Progress::Text("answer".into()),
            Progress::Text(".".into()),
        ]
    );
}
#[test]
fn a_chunk_without_choices_before_the_answer_is_skipped() {
    let mut cb = |_| {};
    let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
    for event in [
        // Azure reports its check of the prompt first.
        json!({"id":"","model":"","choices":[],"prompt_filter_results":[{"prompt_index":0}]}),
        chunk(json!({"content":"hi"}), json!("stop")),
    ] {
        stream
            .consume(&serde_json::to_vec(&event).unwrap())
            .unwrap();
    }
    assert!(stream.consume(b"[DONE]").unwrap());
    assert_eq!(stream.into_response().unwrap().message.text, "hi");
}
#[test]
fn an_answer_as_long_as_ev_asks_for_may_take_an_event_per_token() {
    let tokens = crate::default_output_tokens("router", "Smart").unwrap();
    let mut cb = |_| {};
    let mut stream = Stream::new("router", "Smart", &mut cb, Instant::now());
    let token = serde_json::to_vec(&chunk(json!({"content":"a "}), Value::Null)).unwrap();
    for _ in 0..tokens {
        stream.consume(&token).unwrap();
    }
    let end = serde_json::to_vec(&chunk(json!({}), json!("stop"))).unwrap();
    stream.consume(&end).unwrap();
    assert!(stream.consume(b"[DONE]").unwrap());
    let text = stream.into_response().unwrap().message.text;
    assert_eq!(text.len(), 2 * tokens as usize);
}
#[test]
fn output_after_finish_and_changing_call_identity_fail() {
    let mut cb = |_| {};
    let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
    stream
        .consume(&serde_json::to_vec(&chunk(json!({}), json!("stop"))).unwrap())
        .unwrap();
    assert!(
        stream
            .consume(&serde_json::to_vec(&chunk(json!({"content":"late"}), Value::Null)).unwrap())
            .is_err()
    );
    let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
    for id in ["a", "b"] {
        let result=stream.consume(&serde_json::to_vec(&chunk(json!({"tool_calls":[{"index":0,"id":id,"function":{"name":"t","arguments":"{}"}}]}),Value::Null)).unwrap());
        if id == "b" {
            assert!(result.is_err());
        }
    }
}
/// What a chat replays of an assistant message that `deltas` streamed.
fn replayed(deltas: &[Value]) -> Value {
    let mut cb = |_| {};
    let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
    for delta in deltas {
        let event = chunk(delta.clone(), Value::Null);
        stream
            .consume(&serde_json::to_vec(&event).unwrap())
            .unwrap();
    }
    let finish = if stream.calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    };
    let end = chunk(json!({}), json!(finish));
    stream.consume(&serde_json::to_vec(&end).unwrap()).unwrap();
    stream.consume(b"[DONE]").unwrap();
    let answer = stream.into_response().unwrap().message;
    // as the journal keeps it.
    let answer: Message = serde_json::from_value(serde_json::to_value(answer).unwrap()).unwrap();
    let chat = Chat::new(Config::new(
        "p".into(),
        "m".into(),
        "https://example.com/v1".into(),
        Arc::new(|| Ok(String::new())),
    ))
    .unwrap();
    let request = Request {
        messages: vec![answer.into()],
        ..Request::default()
    };
    chat.body(&request).unwrap()["messages"][0].clone()
}
#[test]
fn reasoning_details_go_back_as_the_model_wrote_them() {
    let text = |text: &str| json!({"type":"reasoning.text","text":text,"index":0,"format":"f"});
    let encrypted = json!({"type":"reasoning.encrypted","data":"opaque","id":"c","index":0});
    let sent = replayed(&[
        json!({"reasoning":"look ","reasoning_details":[text("look ")]}),
        json!({"reasoning":"first","reasoning_details":[text("first")]}),
        json!({"reasoning_details":[{"type":"reasoning.text","signature":"signed","index":0}]}),
        // a signed block is complete; the same index starts another.
        json!({"reasoning":"then","reasoning_details":[text("then")]}),
        json!({"tool_calls":[{"index":0,"id":"c","function":{"name":"read","arguments":"{}"}}],
            "reasoning_details":[encrypted]}),
    ]);
    assert_eq!(
        sent["reasoning_details"],
        json!([
            {"type":"reasoning.text","text":"look first","signature":"signed","index":0,"format":"f"},
            text("then"),
            encrypted,
        ])
    );
    assert!(sent.get("reasoning").is_none(), "{sent}");
    let sent = replayed(&[json!({"content":"done","reasoning_details":[text("why")]})]);
    assert_eq!(
        sent,
        json!({"role":"assistant","content":"done","reasoning_details":[text("why")]})
    );
}
#[test]
fn signed_reasoning_keeps_distinct_blocks_even_when_the_index_repeats() {
    for index in [None, Some(0)] {
        let mut a = json!({"type":"reasoning.text","text":"first","id":"a"});
        let mut b = json!({"type":"reasoning.text","text":"second","id":"b"});
        let mut signature = json!({"type":"reasoning.text","signature":"signed"});
        if let Some(index) = index {
            for part in [&mut a, &mut b, &mut signature] {
                part["index"] = json!(index);
            }
        }
        let sent = replayed(&[
            json!({"reasoning_details":[a,b]}),
            json!({"content":"done","reasoning_details":[signature]}),
        ]);
        b["signature"] = json!("signed");
        assert_eq!(sent["reasoning_details"], json!([a, b]));
    }
}
#[test]
fn the_reasoning_limit_includes_metadata_on_later_pieces() {
    let mut cb = |_| {};
    let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
    let start = json!({"type":"reasoning.text","text":"hi"});
    stream.record_detail(&start).unwrap();
    let end = json!({"type":"reasoning.text","format":"f".repeat(4 << 20)});
    assert!(stream.record_detail(&end).is_err());
}
#[test]
fn a_long_block_in_small_pieces_fits_the_byte_limit() {
    let piece = json!({"type":"reasoning.text","text":"a ","index":0,"format":"f".repeat(400)});
    let mut cb = |_| {};
    let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
    for _ in 0..20_000 {
        stream.record_detail(&piece).unwrap();
    }
    assert_eq!(stream.details.len(), 1);
    let block = json!({"type":"reasoning.encrypted","data":"a".repeat(5 << 20)});
    assert!(stream.record_detail(&block).is_err());
}
#[test]
fn a_call_s_thought_signature_goes_back_with_the_call() {
    let extra = json!({"google":{"thought_signature":"opaque"}});
    let sent = replayed(&[json!({"tool_calls":[
        {"index":0,"id":"a","extra_content":extra,"function":{"name":"read","arguments":"{}"}},
        {"index":1,"id":"b","function":{"name":"read","arguments":"{}"}},
    ]})]);
    assert_eq!(sent["tool_calls"][0]["extra_content"], extra);
    assert!(sent["tool_calls"][1].get("extra_content").is_none());
}
#[test]
fn multiple_choices_negative_usage_and_legacy_calls_fail() {
    for value in [
        json!({"choices":[{"index":0,"delta":{}},{"index":1,"delta":{}}]}),
        json!({"choices":[],"usage":{"prompt_tokens":-1}}),
        chunk(json!({"function_call":{"name":"old"}}), Value::Null),
    ] {
        let mut cb = |_| {};
        let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
        assert!(
            stream
                .consume(&serde_json::to_vec(&value).unwrap())
                .is_err()
        );
    }
}
#[test]
fn progress_makes_reasoning_and_tool_fragments_unsafe_to_retry() {
    for delta in [
        json!({"content":"a"}),
        json!({"reasoning":"hidden"}),
        json!({"tool_calls":[{"index":0,"id":"c","function":{"name":"tool","arguments":"{"}}]}),
    ] {
        let mut cb = |_| {};
        let mut stream = Stream::new("p", "m", &mut cb, Instant::now());
        stream
            .consume(&serde_json::to_vec(&chunk(delta, Value::Null)).unwrap())
            .unwrap();
        assert!(stream.observed);
    }
}
