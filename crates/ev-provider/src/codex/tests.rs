use super::*;

#[test]
fn retry_after_distinguishes_nonnegative_delays_from_malformed_values() {
    let before_date = SystemTime::UNIX_EPOCH + Duration::from_secs(784_111_776);
    for date in [
        "Sun, 06 Nov 1994 08:49:37 GMT",
        "Sunday, 06-Nov-94 08:49:37 GMT",
        "Sun Nov  6 08:49:37 1994",
    ] {
        assert_eq!(
            parse_retry_after(date, before_date),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            parse_retry_after(date, before_date + Duration::from_secs(2)),
            Some(Duration::ZERO)
        );
    }
    assert_eq!(parse_retry_after(" 0 ", before_date), Some(Duration::ZERO));
    assert_eq!(
        parse_retry_after("120", before_date),
        Some(Duration::from_secs(120))
    );
    assert_eq!(
        parse_retry_after("18446744073709551616", before_date),
        Some(Duration::MAX)
    );
    for invalid in [
        "",
        "-1",
        "+1",
        "1.5",
        "soon",
        "Sun, 32 Nov 1994 08:49:37 GMT",
    ] {
        assert_eq!(parse_retry_after(invalid, before_date), None, "{invalid}");
    }
}
use crate::{Attachment, Replay};

/// What a fresh build sends: the encoding of `body`.
fn fresh(request: &Request, compact: bool) -> Vec<u8> {
    let mut body = body("gpt-test", "high", false, request).unwrap();
    if compact {
        body["input"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"compaction_trigger"}));
    }
    serde_json::to_vec(&body).unwrap()
}

#[test]
fn appending_a_tool_result_does_not_double_a_cached_request() {
    let mut request = Request {
        messages: vec![Arc::new(Message {
            role: "user".into(),
            text: "a".repeat(1 << 20),
            ..Message::default()
        })],
        ..Request::default()
    };
    let mut sent = Vec::new();
    let envelope = envelope("gpt-test", "high", false, &request).unwrap();
    encode("gpt-test", false, &envelope, &request, false, &mut sent).unwrap();
    request.messages.push(Arc::new(Message {
        role: "tool".into(),
        tool_call_id: "c1".into(),
        text: "line 1234\n".repeat(5120),
        ..Message::default()
    }));
    let bytes = encode("gpt-test", false, &envelope, &request, false, &mut sent).unwrap();
    assert_eq!(bytes, fresh(&request, false));
    assert!(
        bytes.capacity() < bytes.len() + (64 << 10),
        "capacity {} for {} bytes",
        bytes.capacity(),
        bytes.len()
    );
}

#[test]
fn encoding_reuses_only_equal_messages_and_matches_a_fresh_body() {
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
        role: "assistant".into(),
        phase: "commentary".into(),
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "shell".into(),
            arguments: json!({"command":"ls","é":"\u{0}"}),
        }],
        ..Message::default()
    };
    let replayed = Message {
        role: "assistant".into(),
        text: "seen".into(),
        tool_calls: call.tool_calls.clone(),
        replay: Some(Replay {
            provider: "codex-output".into(),
            model: "gpt-test".into(),
            items: vec![json!({"type":"function_call","call_id":"c1","name":"shell"})],
            ..Replay::default()
        }),
        ..Message::default()
    };
    let result = Message {
        role: "tool".into(),
        tool_call_id: "c1".into(),
        text: "out".into(),
        attachments: vec![image("shot")],
        ..Message::default()
    };
    let mut request = Request {
        session: "s".into(),
        instructions: "be brief".into(),
        messages: [
            text("user", "hello"),
            call.clone(),
            result.clone(),
            replayed,
            text("user", "next"),
        ]
        .map(Arc::new)
        .into(),
        ..Request::default()
    };
    let mut sent = Vec::new();
    let mut check = |request: &Request, compact: bool| {
        let envelope = envelope("gpt-test", "high", false, request).unwrap();
        let encoded = encode("gpt-test", false, &envelope, request, compact, &mut sent).unwrap();
        assert_eq!(
            String::from_utf8(encoded).unwrap(),
            String::from_utf8(fresh(request, compact)).unwrap()
        );
    };
    check(&request, false);
    check(&request, false);
    // a call appends results; compaction sends the same history.
    request.messages.push(Arc::new(call.clone()));
    request.messages.push(Arc::new(result));
    check(&request, false);
    check(&request, true);
    // an earlier message changes in place, keeping its size; the
    // encoder's shared copy makes this a new message.
    Arc::make_mut(&mut request.messages[0]).text = "hallo".into();
    check(&request, false);
    Arc::make_mut(&mut request.messages[1]).tool_calls[0].arguments =
        json!({"command":"la","é":"\u{0}"});
    check(&request, false);
    // messages shift, and enough images arrive to age the first.
    request.messages.remove(0);
    for n in 0..9 {
        request.messages.push(Arc::new(Message {
            attachments: vec![image(&format!("i{n}"))],
            ..text("user", "look")
        }));
    }
    check(&request, false);
    request.messages.truncate(2);
    request.max_output_tokens = Some(64);
    request.instructions = "be terse".into();
    check(&request, false);
    request.messages.clear();
    check(&request, false);
    // empty projections between cached and new items add no separators.
    for item in ["", "one", "", "two\n\"é\"", ""] {
        request.messages.push(Arc::new(text("assistant", item)));
    }
    check(&request, false);
    check(&request, true);
    Arc::make_mut(&mut request.messages[1]).text.clear();
    check(&request, false);
}

fn run(events: Vec<Value>, compact: bool) -> Result<Response, Error> {
    let mut progress = |_| {};
    let mut stream = Stream::new(
        "test-model",
        &mut progress,
        Instant::now(),
        compact,
        SystemTime::now,
    );
    for event in events {
        stream.consume(&serde_json::to_vec(&event)?)?;
    }
    stream.into_response()
}
#[test]
fn a_usage_says_whether_it_counted_the_cache() {
    for (value, counts, reported) in [
        // no usage, or one without the count: nothing reported.
        (Value::Null, (0, 0), (false, false)),
        (
            json!({"input_tokens":7,"output_tokens":5}),
            (0, 0),
            (false, false),
        ),
        (
            json!({"input_tokens":7,"input_tokens_details":{"cached_tokens":null}}),
            (0, 0),
            (false, false),
        ),
        // a zero is a count; Codex counts no cache writes.
        (
            json!({"input_tokens":7,"input_tokens_details":{"cached_tokens":0}}),
            (0, 0),
            (true, false),
        ),
        (
            json!({"input_tokens":7,"input_tokens_details":{"cached_tokens":3}}),
            (3, 0),
            (true, false),
        ),
        (
            json!({"input_tokens":7,"input_tokens_details":{"cached_tokens":3,"cache_write_tokens":0}}),
            (3, 0),
            (true, true),
        ),
    ] {
        let (usage, said) = usage(&value);
        assert_eq!(
            (usage.cached_input_tokens, usage.cache_write_tokens),
            counts,
            "{value}"
        );
        assert_eq!((said.read, said.write), reported, "{value}");
    }
}
#[test]
fn function_calls_need_a_unique_id_and_a_name() {
    let call = |id: &str, name: &str| json!({"type":"function_call","call_id":id,"name":name,"arguments":"{}"});
    for output in [
        json!([{"type":"function_call","name":"read_file","arguments":"{}"}]),
        json!([call("c", "")]),
        json!([call("dup", "read_file"), call("dup", "shell")]),
    ] {
        let response = run(
            vec![json!({"type":"response.completed","response":{"output":output}})],
            false,
        );
        assert!(matches!(response, Err(Error::Protocol(_))), "{output}");
    }
    let response = run(
        vec![json!({"type":"response.completed","response":{"output":[call("a", "read_file"), call("b", "shell")]}})],
        false,
    )
    .unwrap();
    assert_eq!(response.message.tool_calls.len(), 2);
}
#[test]
fn a_stream_past_its_total_budget_is_refused() {
    let mut progress = |_| {};
    let mut stream = Stream::new(
        "test-model",
        &mut progress,
        Instant::now(),
        false,
        SystemTime::now,
    );
    let delta = serde_json::to_vec(
        &json!({"type":"response.output_text.delta","delta":"x".repeat(1 << 20)}),
    )
    .unwrap();
    let error = (0..65)
        .map(|_| stream.consume(&delta))
        .find_map(Result::err)
        .expect("the budget ends the stream");
    assert!(error.to_string().contains("exceeds limit"), "{error}");
}
#[test]
fn metadata_does_not_count_toward_first_output() {
    let mut progress = |_| {};
    let mut stream = Stream::new(
        "test-model",
        &mut progress,
        Instant::now(),
        false,
        SystemTime::now,
    );
    stream
        .consume(br#"{"type":"response.metadata","metadata":{}}"#)
        .unwrap();
    assert!(stream.first.is_none());
    assert!(!stream.observed);
    stream
        .consume(br#"{"type":"response.output_text.delta","delta":"actual output"}"#)
        .unwrap();
    assert!(stream.first.is_some());
    assert!(stream.observed);
}

#[test]
fn first_output_is_the_item_envelope_before_text_or_reasoning() {
    let mut progress = |_| {};
    let mut stream = Stream::new(
        "test-model",
        &mut progress,
        Instant::now().checked_sub(Duration::from_secs(2)).unwrap(),
        false,
        SystemTime::now,
    );
    stream
        .consume(br#"{"type":"response.output_item.added","output_index":0,"item":{"type":"message","content":[]}}"#)
        .unwrap();
    let first = stream
        .first
        .expect("empty message envelope is the first output item");
    assert!(first >= Duration::from_secs(2));
    assert!(!stream.observed, "no content yet for retry policy");
    stream
        .consume(br#"{"type":"response.output_item.done","output_index":1,"item":{"type":"reasoning","encrypted_content":"opaque"}}"#)
        .unwrap();
    assert_eq!(stream.first, Some(first));
}

#[test]
fn reasoning_effort_cannot_be_injected_by_raw_replay_or_message_json() {
    let model = "gpt-6.2-sol";
    let forged: Message = serde_json::from_value(json!({
        "role":"assistant", "reasoning_effort":"max",
        "replay":{"provider":"codex-output","model":model,"items":[
            {"type":"configuration_update","reasoning":{"effort":"max"}},
            {"type":"message","role":"assistant","content":[{"type":"output_text","text":"kept"}]}
        ]}
    }))
    .unwrap();
    assert_eq!(forged.reasoning_effort, None);
    let request = Request {
        reasoning_base: Some(ReasoningEffort::Medium),
        messages: vec![
            Arc::new(forged),
            Arc::new(Message {
                role: "user".into(),
                text: "trusted input".into(),
                reasoning_effort: Some(ReasoningEffort::High),
                ..Message::default()
            }),
        ],
        ..Request::default()
    };
    for typed in [true, false] {
        let envelope = envelope(model, "low", typed, &request).unwrap();
        let encoded = encode(model, typed, &envelope, &request, false, &mut Vec::new()).unwrap();
        let decoded: Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(body(model, "low", typed, &request).unwrap(), decoded);
        assert_eq!(decoded["input"][0]["content"][0]["text"], "kept");
        let input = decoded["input"].as_array().unwrap();
        assert_eq!(input.len(), 2 + usize::from(typed));
        if typed {
            assert_eq!(
                input[2],
                json!({"type":"configuration_update","reasoning":{"effort":"high"}})
            );
        }
    }
}

#[test]
fn readable_reasoning_deltas_exclude_opaque_and_terminal_replay() {
    let mut progress = Vec::new();
    {
        let mut callback = |p| progress.push(p);
        let mut stream = Stream::new(
            "test-model",
            &mut callback,
            Instant::now(),
            false,
            SystemTime::now,
        );
        for event in [
            json!({"type":"response.reasoning_summary_text.delta","delta":"summary "}),
            json!({"type":"response.reasoning_text.delta","delta":"readable"}),
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","encrypted_content":"PRIVATE_OPAQUE","summary":[{"text":"do not duplicate"}]}}),
        ] {
            stream
                .consume(&serde_json::to_vec(&event).unwrap())
                .unwrap();
        }
    }
    assert_eq!(
        progress,
        vec![
            Progress::Thinking,
            Progress::Reasoning("summary ".into()),
            Progress::Reasoning("readable".into())
        ]
    );
}

#[test]
fn explicit_empty_and_null_terminal_output_discard_streamed_work() {
    for terminal in [Value::Null, json!([])] {
        let response = run(
            vec![
                json!({"type":"response.output_text.delta","delta":"discard legacy"}),
                json!({"type":"response.output_text.delta","output_index":1,"content_index":0,"delta":"discard indexed"}),
                json!({"type":"response.output_text.delta","output_index":1,"delta":"discard unindexed part"}),
                json!({"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":"old","name":"shell","arguments":"{}"}}),
                json!({"type":"response.completed","response":{"output":terminal}}),
            ],
            false,
        )
        .unwrap();
        assert_eq!(response.message.text, "");
        assert_eq!(
            response.message.tool_calls,
            [] as [ev_protocol::model::ToolCall; 0]
        );
        assert!(response.message.replay.is_none());
    }
}
#[test]
fn absent_terminal_output_preserves_delta_only_text() {
    let response = run(
        vec![
            json!({"type":"response.output_text.delta","delta":"kept"}),
            json!({"type":"response.completed","response":{}}),
        ],
        false,
    )
    .unwrap();
    assert_eq!(response.message.text, "kept");
}
#[test]
fn ordered_full_replay_replaces_generic_projection_and_restores_arguments() {
    let output = json!([{"type":"reasoning","id":"r","encrypted_content":"opaque"},{"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"searching"}]},{"type":"function_call","call_id":"c","name":"read","arguments":"{\"path\":\"a\"}"},{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"done"}]}]);
    let response = run(
        vec![
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","content":[{"type":"output_text","text":"discard done"}]}}),
            json!({"type":"response.output_text.delta","output_index":4,"content_index":0,"delta":"discard pending"}),
            json!({"type":"response.completed","response":{"output":output}}),
        ],
        false,
    )
    .unwrap();
    assert_eq!(response.message.phase, "final_answer");
    assert_eq!(response.message.text, "searchingdone");
    let replay = response.message.replay.as_ref().unwrap();
    assert_eq!(replay.provider, "codex-output");
    assert!(
        replay.items[2].get("arguments").is_none(),
        "canonical arguments need not be stored"
    );
    let request = Request {
        messages: vec![Arc::new(response.message)],
        ..Request::default()
    };
    let wire = body("test-model", "high", false, &request).unwrap();
    assert_eq!(wire["input"], output);
}
#[test]
fn partial_replay_preserves_completed_call_arguments() {
    let arguments = r#"{ "x" : 1 }"#;
    let call = json!({"type":"function_call","call_id":"c","name":"read","arguments":arguments});
    let text = json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Checking."}]});
    let response = run(
        vec![
            json!({"type":"response.output_text.delta","delta":"Checking."}),
            json!({"type":"response.output_item.done","output_index":0,"item":call}),
            json!({"type":"response.completed","response":{}}),
        ],
        false,
    )
    .unwrap();
    assert_eq!(response.message.tool_calls[0].arguments, json!({"x":1}));
    let message: Message =
        serde_json::from_slice(&serde_json::to_vec(&response.message).unwrap()).unwrap();
    // older binaries forward partial replay items verbatim before generic lowering.
    assert_eq!(message.replay.as_ref().unwrap().items, [] as [Value; 0]);
    let request = Request {
        messages: vec![Arc::new(message)],
        ..Request::default()
    };
    assert_eq!(
        body("test-model", "high", false, &request).unwrap()["input"],
        json!([text, call])
    );
    assert_eq!(
        body("other-model", "high", false, &request).unwrap()["input"],
        json!([text, {"type":"function_call","call_id":"c","name":"read","arguments":"{\"x\":1}"}])
    );
}
#[test]
fn replay_preserves_service_argument_text_after_message_round_trip() {
    let arguments = r#"{ "x" : 1 }"#;
    let call = json!({"type":"function_call","call_id":"c","name":"read","arguments":arguments});
    let terminal = vec![json!({"type":"response.completed","response":{"output":[call]}})];
    let item_completion = vec![
        json!({"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"c","name":"read","arguments":""}}),
        json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":r#"{ "x" : "#}),
        json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"1 }"}),
        json!({"type":"response.output_item.done","output_index":0,"item":call}),
        json!({"type":"response.completed","response":{}}),
    ];
    for (path, events) in [("terminal", terminal), ("item completion", item_completion)] {
        let response = run(events, false).unwrap();
        assert_eq!(
            response.message.tool_calls[0].arguments,
            json!({"x":1}),
            "{path}"
        );
        let message: Message =
            serde_json::from_slice(&serde_json::to_vec(&response.message).unwrap()).unwrap();
        let request = Request {
            messages: vec![Arc::new(message)],
            ..Request::default()
        };
        let wire = body("test-model", "high", false, &request).unwrap();
        let replayed = wire["input"][0]["arguments"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(replayed).unwrap();
        assert_eq!(
            parsed, request.messages[0].tool_calls[0].arguments,
            "{path}"
        );
        assert_eq!(replayed, arguments, "{path}");
    }
}
#[test]
fn legacy_replay_supplements_and_cross_model_replay_falls_back() {
    let message = Message {
        role: "assistant".into(),
        text: "plain".into(),
        replay: Some(Replay {
            provider: "codex".into(),
            model: "a".into(),
            items: vec![json!({"type":"reasoning","encrypted_content":"opaque"})],
            ..Replay::default()
        }),
        ..Message::default()
    };
    let request = Request {
        messages: vec![Arc::new(message)],
        ..Request::default()
    };
    let same = body("a", "", false, &request).unwrap();
    assert_eq!(same["input"].as_array().unwrap().len(), 2);
    let other = body("b", "", false, &request).unwrap();
    assert_eq!(other["input"].as_array().unwrap().len(), 1);
    assert_eq!(other["input"][0]["content"][0]["text"], "plain");
}
#[test]
fn completed_message_text_overrides_streamed_delta() {
    let response=run(vec![json!({"type":"response.output_text.delta","delta":"wrong"}),json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"right"}]}}),json!({"type":"response.completed","response":{}})],false).unwrap();
    assert_eq!(response.message.text, "right");
}
#[test]
fn interleaved_parts_keep_index_order_and_replay_only_complete_reasoning() {
    let reasoning = json!({"type":"reasoning","id":"r","encrypted_content":"opaque"});
    for announced_final in [false, true] {
        let mut events = vec![
            json!({"type":"response.refusal.delta","output_index":4,"content_index":4_294_967_296_u64,"delta":"refusal."}),
            json!({"type":"response.output_text.delta","output_index":1,"content_index":0,"delta":"check"}),
            json!({"type":"response.output_text.delta","output_index":1,"delta":"ing"}),
            json!({"type":"response.output_text.delta","output_index":4,"content_index":2,"delta":"Answer "}),
            json!({"type":"response.output_item.done","output_index":1,"item":{"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"Checking. "}]}}),
        ];
        if announced_final {
            events.push(json!({"type":"response.output_item.added","output_index":4,"item":{"type":"message","role":"assistant","content":[]}}));
        }
        events.extend([
            json!({"type":"response.output_text.delta","output_index":4,"content_index":2,"delta":"before "}),
            json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
            json!({"type":"response.completed","response":{}}),
        ]);
        let message = run(events, false).unwrap().message;
        let expected = "Checking. Answer before refusal.";
        assert_eq!(message.text, expected);
        assert!(message.phase.is_empty(), "{message:?}");
        assert_eq!(message.replay.as_ref().unwrap().provider, "codex");
        let request = Request {
            messages: vec![Arc::new(message)],
            ..Request::default()
        };
        assert_eq!(
            body("test-model", "high", false, &request).unwrap()["input"],
            json!([reasoning, {"type":"message","role":"assistant","content":[{"type":"output_text","text":expected}]}])
        );
    }
}
#[test]
fn text_deltas_do_not_override_incompatible_or_completed_items() {
    let mut progress = Vec::new();
    let mut callback = |p| progress.push(p);
    let mut stream = Stream::new(
        "test-model",
        &mut callback,
        Instant::now(),
        false,
        SystemTime::now,
    );
    for event in [
        json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"untyped"}),
        json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning"}}),
        json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"wrong kind"}),
        json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","content":[]}}),
        json!({"type":"response.output_item.done","output_index":1,"item":{"type":"message","content":[{"type":"output_text","text":"canonical"}]}}),
        json!({"type":"response.output_text.delta","output_index":1,"content_index":0,"delta":"too late"}),
        json!({"type":"response.completed","response":{}}),
    ] {
        stream
            .consume(&serde_json::to_vec(&event).unwrap())
            .unwrap();
    }
    assert_eq!(stream.into_response().unwrap().message.text, "canonical");
    assert_eq!(
        progress,
        [Progress::Text("untyped".into()), Progress::Thinking]
    );
}
#[test]
fn mixed_part_indices_require_authoritative_item_text() {
    let response = run(
        vec![
            json!({"type":"response.output_text.delta","output_index":1,"content_index":1,"delta":"indexed"}),
            json!({"type":"response.output_text.delta","output_index":1,"delta":"unknown order"}),
            json!({"type":"response.completed","response":{}}),
        ],
        false,
    );
    assert!(matches!(
        response,
        Err(Error::Protocol(message)) if message == "Codex text deltas mix indexed and unindexed parts"
    ));
}
#[test]
fn unindexed_part_cannot_replace_a_nonempty_positional_snapshot() {
    let item = json!({"type":"message","role":"assistant","content":[
        {"type":"output_text","text":"prefix "},{"type":"output_text","text":""}
    ]});
    let first = [
        json!({"type":"response.output_item.added","output_index":0,"item":item}),
        json!({"type":"response.output_text.delta","output_index":0,"delta":"answer"}),
    ];
    let terminal = json!({"type":"response.completed","response":{}});
    let unfinished = run(
        [first.as_slice(), std::slice::from_ref(&terminal)].concat(),
        false,
    );
    assert!(matches!(unfinished, Err(Error::Protocol(message)) if message.contains("unindexed")));
    let done = json!({"type":"response.output_item.done","output_index":0,"item":{
        "type":"message","role":"assistant","content":[{"type":"output_text","text":"prefix answer"}]
    }});
    let completed = run([first.as_slice(), &[done, terminal]].concat(), false).unwrap();
    assert_eq!(completed.message.text, "prefix answer");
}

#[test]
fn text_deltas_reject_invalid_output_indices_even_without_a_part_index() {
    for output_index in [json!(256), json!(-1), json!("0"), Value::Null] {
        let response = run(
            vec![
                json!({"type":"response.output_text.delta","output_index":output_index,"delta":"invalid"}),
                json!({"type":"response.completed","response":{}}),
            ],
            false,
        );
        assert!(
            matches!(response, Err(Error::Protocol(message)) if message.contains("output index")),
            "{output_index}"
        );
    }
}
#[test]
fn tool_arguments_need_preceding_call() {
    assert!(run(vec![json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"{}"})],false).is_err());
}
#[test]
fn function_argument_fragments_are_reconstructed() {
    let response=run(vec![json!({"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"c","name":"read"}}),json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"{ \"path\" : "}),json!({"type":"response.function_call_arguments.delta","output_index":0,"delta":"\"a\" }"}),json!({"type":"response.completed","response":{}})],false).unwrap();
    assert_eq!(
        response.message.tool_calls[0].arguments,
        json!({"path":"a"})
    );
    let message: Message =
        serde_json::from_slice(&serde_json::to_vec(&response.message).unwrap()).unwrap();
    let request = Request {
        messages: vec![Arc::new(message)],
        ..Request::default()
    };
    assert_eq!(
        body("test-model", "high", false, &request).unwrap()["input"],
        json!([{"type":"function_call","call_id":"c","name":"read","arguments":"{ \"path\" : \"a\" }"}])
    );
}
#[test]
fn compaction_requires_one_checkpoint_and_rejects_tool_work() {
    for output in [
        json!([]),
        json!([{"type":"compaction","encrypted_content":""}]),
        json!([{"type":"compaction","encrypted_content":"a"},{"type":"compaction","encrypted_content":"b"}]),
        json!([{"type":"function_call","name":"shell","arguments":"{}"}]),
    ] {
        assert!(
            run(
                vec![json!({"type":"response.completed","response":{"output":output}})],
                true
            )
            .is_err()
        );
    }
    let response=run(vec![json!({"type":"response.completed","response":{"output":[{"type":"compaction_summary","encrypted_content":"checkpoint","unknown":"retained"}]}})],true).unwrap();
    assert_eq!(
        response.message.replay.unwrap().items[0]["unknown"],
        "retained"
    );
}
#[test]
fn native_compaction_explicit_empty_does_not_fall_back() {
    assert!(run(vec![json!({"type":"response.output_item.done","output_index":0,"item":{"type":"compaction","encrypted_content":"old"}}),json!({"type":"response.completed","response":{"output":null}})],true).is_err());
}
