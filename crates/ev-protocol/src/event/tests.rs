#[test]
fn shared_texts_leave_nothing_behind_once_dropped() {
    let kept = super::Kept::<str>::default();
    let first: std::sync::Arc<str> = "first".into();
    let shared = super::share(&kept, 1, first.clone());
    assert!(std::sync::Arc::ptr_eq(&shared, &first));
    // an equal text under the same hash is the kept one; another under
    // that hash is its own.
    let again = super::share(&kept, 1, "first".into());
    assert!(std::sync::Arc::ptr_eq(&again, &first));
    let other = super::share(&kept, 1, "other".into());
    assert_eq!(&*other, "other");
    assert_eq!(kept.lock().unwrap()[&1].len(), 2);
    // a weak reference holds a text's memory: once no prompt holds a
    // text, keeping any other drops what the table had of it.
    drop((first, shared, again, other));
    let later = super::share(&kept, 2, "later".into());
    let table = kept.lock().unwrap();
    assert_eq!(table.len(), 1);
    assert_eq!(table[&2].len(), 1);
    drop(later);
}
use super::*;

#[test]
fn reply_description_keeps_choice_order_and_skips_missing_options() {
    let query = Query {
        options: [" A ", "B", " "]
            .map(|title| QueryOption {
                title: title.into(),
                ..QueryOption::default()
            })
            .into(),
        ..Query::default()
    };
    for (options, text, expected) in [
        (vec![1, 99, 0], "  more  ", "B, A, more"),
        (vec![2, 0], " ", ", A"),
        (vec![99], " ", ""),
    ] {
        assert_eq!(
            query.describe(&Reply {
                options,
                text: text.into()
            }),
            expected
        );
    }
}

#[test]
fn commentary_before_tool_calls_is_available_to_label_the_run() {
    let preamble: Event = serde_json::from_str(
        r#"{"seq":5,"time":"2026-06-01T12:00:00Z","type":"message","message":{"role":"assistant","phase":"commentary","text":"Run the pairing tests on the new branch."}}"#,
    )
    .unwrap();
    let calls: Event = serde_json::from_str(
        r#"{"seq":6,"time":"2026-06-01T12:00:01Z","type":"message","message":{"role":"assistant","tool_calls":[{"id":"c","name":"shell","arguments":{"command":"cargo test"}}]}}"#,
    )
    .unwrap();
    let preamble = serde_json::to_value(preamble.message.unwrap()).unwrap();
    assert_eq!(calls.message.unwrap().tool_calls.len(), 1);
    assert_eq!(preamble["phase"], "commentary");
    assert_eq!(preamble["text"], "Run the pairing tests on the new branch.");
}

#[test]
fn event_payloads_accept_newer_fields() {
    for line in [
        r#"{"seq":1,"time":"2026-06-01T12:00:00Z","type":"thinking","thinking":{"op":"end","turn":"t","segment":"s","duration_ms":5,"truncated":false,"interrupted":false,"deferred_ms":3}}"#,
        r#"{"seq":1,"time":"2026-06-01T12:00:00Z","type":"project.associate","project_association":{"request_id":"r","expected_revision":0,"project_id":"p","reason":"x"}}"#,
        r#"{"seq":1,"time":"2026-06-01T12:00:00Z","type":"codemode.result","codemode_result":{"parent":"p","call":"c","text":"","execution":{"state":"not_started","waited_ms":1}}}"#,
        r#"{"seq":1,"time":"2026-06-01T12:00:00Z","type":"codemode.result","codemode_result":{"parent":"p","call":"c","text":"","execution":{"state":"finished","queue_ms":1,"finished_at":"2026-06-01T12:00:00Z","joined_at":"2026-06-01T12:00:00Z","cleanup_ms":0,"waited_ms":1}}}"#,
    ] {
        serde_json::from_str::<Event>(line).expect(line);
    }
}

#[test]
fn a_ping_may_say_why_its_stream_attaches_again() {
    let ping = |raw: &str| serde_json::from_str::<Event>(raw).unwrap().ping;
    let slow = ping(
        r#"{"time":"2026-11-13T10:00:00Z","type":"ping","ping":{"reason":"slow","missed":2}}"#,
    );
    assert_eq!(
        slow.as_deref(),
        Some(&Ping {
            reason: AttachReason::Slow,
            missed: 2,
        })
    );
    let newer = ping(r#"{"time":"2026-11-13T10:00:00Z","type":"ping","ping":{"reason":"moved"}}"#);
    assert_eq!(newer.unwrap().reason, AttachReason::Other);
    // a payload this client cannot read leaves the ping a keep-alive.
    let odd = r#"{"time":"2026-11-13T10:00:00Z","type":"ping","ping":{"missed":"x"}}"#;
    assert_eq!(ping(odd), None);
    assert_eq!(
        ping(r#"{"time":"2026-11-13T10:00:00Z","type":"ping"}"#),
        None
    );
}

#[test]
fn a_missing_credential_end_names_its_connection() {
    // the shape a client had before the reason existed.
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum OldReason {
        None,
        Compaction,
        #[serde(other)]
        Other,
    }
    #[derive(Deserialize)]
    struct OldEnd {
        reason: OldReason,
        status: String,
        error: String,
    }
    let raw = r#"{"id":"t","status":"error","error":"no key","reason":"credentials","connection":"local","usage":{}}"#;
    let end: TurnEnd = serde_json::from_str(raw).unwrap();
    assert_eq!(end.reason, EndReason::Credentials);
    assert_eq!(end.connection, "local");
    assert_eq!(
        serde_json::to_value(&end).unwrap()["connection"],
        serde_json::json!("local")
    );
    // the older client reads the reason as `Other`, ignores the
    // connection, and keeps the error.
    let old: OldEnd = serde_json::from_str(raw).unwrap();
    assert_eq!(old.reason, OldReason::Other);
    assert_eq!(
        (old.status.as_str(), old.error.as_str()),
        ("error", "no key")
    );
    for (known, reason) in [
        ("none", OldReason::None),
        ("compaction", OldReason::Compaction),
    ] {
        let raw = format!(r#"{{"reason":"{known}","status":"","error":""}}"#);
        assert_eq!(serde_json::from_str::<OldEnd>(&raw).unwrap().reason, reason);
    }
}

#[test]
fn turn_ends_of_old_journals_decode_and_keep_their_shape() {
    // what servers wrote before an end could name a connection.
    for (raw, reason) in [
        (r#"{"id":"t","status":"done"}"#, EndReason::None),
        (
            r#"{"id":"t","status":"error","error":"e","reason":"","usage":{}}"#,
            EndReason::Other,
        ),
        (
            r#"{"id":"t","status":"error","error":"e","reason":"compaction","usage":{}}"#,
            EndReason::Compaction,
        ),
        (
            r#"{"id":"t","status":"error","error":"e","reason":"from-a-newer-server"}"#,
            EndReason::Other,
        ),
    ] {
        let end: TurnEnd = serde_json::from_str(raw).expect(raw);
        assert_eq!(end.reason, reason, "{raw}");
        assert_eq!(end.connection, "", "{raw}");
        // an end that names no connection encodes as it always did.
        assert!(
            serde_json::to_value(&end)
                .unwrap()
                .get("connection")
                .is_none()
        );
    }
}

#[test]
fn retired_ownership_is_refused_not_projected_as_a_directory() {
    for field in ["pod", "workspace", "discovery"] {
        let mut old = serde_json::json!({"id": "fixture", "cwd": "/work"});
        old[field] = serde_json::json!({});
        let error = serde_json::from_value::<Session>(old).unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("retired session ownership field: {field}"))
        );
    }

    let current: Session = serde_json::from_value(serde_json::json!({
        "id": "fixture", "cwd": "/work", "pod": null, "workspace": null, "discovery": null
    }))
    .unwrap();
    assert_eq!(current.cwd, "/work");
    let encoded = serde_json::to_value(current).unwrap();
    for field in ["pod", "workspace", "discovery"] {
        assert!(encoded.get(field).is_none());
    }
}

#[test]
fn retired_workspace_base_is_not_projected() {
    let old = serde_json::json!({
        "seq": 2, "time": "2026-10-18T12:00:02Z", "type": "workspace_base",
        "workspace_base": {"commit": "abc"}
    });
    assert!(
        serde_json::from_value::<Event>(old)
            .unwrap_err()
            .to_string()
            .contains("retired workspace event: workspace_base")
    );
}

#[test]
fn readiness_does_not_carry_old_checkout_metadata() {
    for field in ["branch", "commit"] {
        let mut old = serde_json::json!({"id": "s", "path": "/work"});
        old[field] = serde_json::json!("retired");
        assert!(serde_json::from_value::<WorkspaceReady>(old).is_err());
    }
    let current: WorkspaceReady = serde_json::from_value(serde_json::json!({
        "id": "s", "path": "/work"
    }))
    .unwrap();
    let encoded = serde_json::to_value(current).unwrap();
    assert!(encoded.get("branch").is_none());
    assert!(encoded.get("commit").is_none());
}

#[test]
fn usage_adds_reported_costs() {
    let mut total: Usage =
        serde_json::from_str(r#"{"input_tokens":164,"output_tokens":14,"cost_usd":0.000014936}"#)
            .unwrap();
    total.add(serde_json::from_str(r#"{"input_tokens":10,"output_tokens":2}"#).unwrap());
    assert_eq!((total.input_tokens, total.output_tokens), (174, 16));
    assert!((total.cost_usd - 0.000_014_936).abs() < 1e-12);
}

#[test]
fn cache_writes_are_kept_only_when_reported() {
    let model = |text: &str| -> crate::model::Usage { serde_json::from_str(text).unwrap() };
    let mut usage = model(r#"{"input_tokens":10,"output_tokens":1}"#);
    // a record without cache writes keeps its bytes.
    assert_eq!(
        serde_json::to_string(&usage).unwrap(),
        r#"{"input_tokens":10,"output_tokens":1}"#
    );
    usage.add(model(r#"{"input_tokens":5,"cache_write_tokens":4}"#));
    let recorded = serde_json::to_string(&usage).unwrap();
    assert!(recorded.contains(r#""cache_write_tokens":4"#), "{recorded}");
    let presented: Usage = serde_json::from_str(&recorded).unwrap();
    assert_eq!(presented.cache_write_tokens, 4);
}

/// The fast path must decode every time as chrono does, and leave
/// every text it does not take to chrono.
#[test]
fn server_times_decode_as_chrono_does() {
    let mut texts: Vec<String> = [
        "2026-10-18T22:21:56.587848+02:00",
        "2026-10-18T22:21:56Z",
        "2026-10-18T22:21:56.5Z",
        "2026-10-18T22:21:56.123456789-07:30",
        "2026-10-18T22:21:56.1234567891Z",
        "2026-10-18T22:21:56.Z",
        "2026-10-18T22:21:60Z",
        "2026-10-18T22:21:59.999999999+23:59",
        "2026-10-18T22:21:59-00:00",
        "2026-10-18T24:00:00Z",
        "2026-02-29T00:00:00Z",
        "2024-02-29T00:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-10-18t22:21:56z",
        "2026-10-18 22:21:56Z",
        "2026-10-18T22:21:56+0200",
        "2026-10-18T22:21:56+24:00",
        "2026-10-18T22:21:56+02:60",
        "0000-01-01T00:00:00Z",
        "9999-12-31T23:59:59.999999999Z",
        "+2026-10-18T22:21:56Z",
        "2026-1-18T22:21:56Z",
        "2026-10-18T22:21:5aZ",
        "",
    ]
    .map(String::from)
    .to_vec();
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for _ in 0..20_000 {
        let digits = usize::try_from(next(11)).unwrap();
        let fraction = if digits == 0 {
            String::new()
        } else {
            format!(".{:010}", next(10u64.pow(10)))[..=digits].to_string()
        };
        let offset = match next(3) {
            0 => "Z".to_string(),
            1 => format!("+{:02}:{:02}", next(26), next(62)),
            _ => format!("-{:02}:{:02}", next(26), next(62)),
        };
        texts.push(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{fraction}{offset}",
            next(10_000),
            next(14),
            next(33),
            next(26),
            next(62),
            next(62),
        ));
    }
    for text in texts {
        let json = serde_json::to_string(&text).unwrap();
        let fast =
            server_time(&mut serde_json::Deserializer::from_str(&json)).map_err(|e| e.to_string());
        let chrono = serde_json::from_str::<Time>(&json).map_err(|e| e.to_string());
        assert_eq!(fast, chrono, "{text}");
        if let Ok(time) = fast {
            assert_eq!(time.offset(), chrono.unwrap().offset(), "{text}");
        }
    }
    assert!(parse_server_time(b"2026-10-18T22:21:56.587848+02:00").is_some());
    let wrong = serde_json::from_str::<Event>(r#"{"time":5,"type":"ping"}"#).unwrap_err();
    assert!(
        wrong
            .to_string()
            .contains("expected an RFC 3339 formatted date and time string"),
        "{wrong}"
    );
}
