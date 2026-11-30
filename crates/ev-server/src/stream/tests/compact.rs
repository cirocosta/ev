use super::*;
use axum::http::{Request, StatusCode};
use tower::ServiceExt as _;

fn records(bytes: &[u8]) -> impl Iterator<Item = Value> + '_ {
    bytes
        .split_inclusive(|&b| b == b'\n')
        .map(|line| serde_json::from_slice(line).unwrap())
}

pub(crate) async fn replay(app: &App, id: &str, query: &str) -> Vec<u8> {
    let mut request = Request::builder()
        .uri(format!("/v1/sessions/{id}/events{query}"))
        .header("X-Ev-Client", "compact-test");
    if !app.trusted {
        request = request.header("Authorization", app.bearer.as_ref());
    }
    let request = request.body(Body::empty()).unwrap();
    let response = crate::router(app.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let mut output = Vec::new();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        output.extend_from_slice(&frame.into_data().unwrap());
        // the replay and initial live frame can share an HTTP chunk.
        if let Some(start) = output.split_inclusive(|&b| b == b'\n').next_back()
            && serde_json::from_slice::<Value>(start).is_ok_and(|value| value["type"] == "live")
        {
            output.truncate(output.len() - start.len());
            return output;
        }
    }
}

#[tokio::test]
async fn compact_replay_keeps_order_and_redacts_full_replay() {
    let root = tempfile::tempdir().unwrap();
    let app = test_app(&root);
    let fixture = include_bytes!("../../../../ev-protocol/tests/fixtures/multiturn.jsonl");
    let session = records(fixture).next().unwrap();
    let id = session["session"]["id"].as_str().unwrap();
    let journals = app.config.state_dir.join("sessions");
    std::fs::create_dir_all(&journals).unwrap();
    std::fs::write(journals.join(format!("{id}.jsonl")), fixture).unwrap();

    let full = replay(&app, id, "").await;
    let compact = replay(&app, id, "?view=compact").await;
    let original: Vec<_> = records(fixture).collect();
    let mut expected_full = original.clone();
    for event in &mut expected_full {
        if event["message"]["replay"]["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["type"] == "reasoning"))
        {
            event["message"].as_object_mut().unwrap().remove("replay");
        }
    }
    assert_ne!(expected_full, original);
    assert_eq!(records(&full).collect::<Vec<_>>(), expected_full);
    let mut edits = 0;
    let mut replays = 0;
    let mut expected = original;
    for event in &mut expected {
        if let Some(message) = event.get_mut("message").and_then(Value::as_object_mut) {
            replays += usize::from(message.remove("replay").is_some());
            if let Some(edit) = message
                .get_mut("facts")
                .and_then(|facts| facts.get_mut("edit"))
            {
                *edit = json!({"path":edit["path"]});
                edits += 1;
            }
        }
    }
    assert!(edits > 0 && replays > 0);
    assert_eq!(records(&compact).collect::<Vec<_>>(), expected);
    assert!(compact.len() < full.len());
    println!(
        "multiturn.jsonl: {} records, {} -> {} bytes",
        expected.len(),
        full.len(),
        compact.len()
    );

    let after = replay(&app, id, "?after=18&view=compact").await;
    assert_eq!(records(&after).collect::<Vec<_>>(), expected[18..]);
    assert_eq!(app.sessions.loaded_infos(), [] as [Value; 0]);
    let loaded = app.sessions.get(id).unwrap();
    assert_eq!(replay(&app, id, "").await, full);
    assert_eq!(replay(&app, id, "?view=compact").await, compact);
    drop(loaded);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn tool_preambles_and_turn_boundaries_survive_both_replay_views() {
    let root = tempfile::tempdir().unwrap();
    let app = test_app(&root);
    let fixture = include_bytes!("tool-preambles.jsonl");
    let session = records(fixture).next().unwrap();
    let id = session["session"]["id"].as_str().unwrap();
    let journals = app.config.state_dir.join("sessions");
    std::fs::create_dir_all(&journals).unwrap();
    std::fs::write(journals.join(format!("{id}.jsonl")), fixture).unwrap();

    for query in ["", "?view=compact"] {
        let bytes = replay(&app, id, query).await;
        let mut pending = None;
        let mut labels = Vec::new();
        for line in bytes.split_inclusive(|&b| b == b'\n') {
            let event: ev_protocol::Event = serde_json::from_slice(line).unwrap();
            if event.turn_end.is_some() {
                pending = None;
            }
            if let Some(message) = event.message.filter(|m| m.role == "assistant") {
                let previous = pending.take();
                let message = serde_json::to_value(message).unwrap();
                let text = message["text"].as_str().unwrap().trim();
                if message["phase"] == "commentary" && !text.is_empty() {
                    pending = Some(text.to_owned());
                }
                if let Some(call) = message["tool_calls"].as_array().unwrap().first() {
                    labels.push((
                        call["id"].as_str().unwrap().to_owned(),
                        pending.take().or(previous),
                    ));
                }
            }
        }
        assert_eq!(
            labels,
            [
                (
                    "call-one".into(),
                    Some("Check which files are present in the directory.".into())
                ),
                ("call-two".into(), None), // no label: use the tally
            ],
            "view {query:?}"
        );
    }
    app.sessions.shutdown().unwrap();
}

const CIPHERTEXT: &str = "encrypted-reasoning-fixture-sentinel";

#[derive(Clone)]
struct ReasoningFixture(Option<&'static str>);

impl ev_session::RuntimeFactory for ReasoningFixture {
    fn provider(&self, _: &Settings) -> Result<Box<dyn ev_provider::Provider>, ev_provider::Error> {
        Ok(Box::new(self.clone()))
    }
}

impl ev_provider::Provider for ReasoningFixture {
    fn model(&self) -> &'static str {
        "test-model"
    }

    fn complete(
        &self,
        _: &ev_provider::Request,
        _: &std::sync::atomic::AtomicBool,
        _: &mut dyn FnMut(ev_provider::Progress),
    ) -> Result<ev_provider::Response, ev_provider::Error> {
        let mut summary = vec![json!({"type":"reasoning_text","text":"not a provider summary"})];
        if let Some(text) = self.0 {
            summary.push(json!({"type":"summary_text","text":text}));
        }
        let message = serde_json::from_value(json!({
            "role":"assistant", "text":"Done.", "replay":{
                "provider":"codex-output", "model":self.model(), "items":[
                    {"type":"reasoning", "summary":summary, "encrypted_content":CIPHERTEXT,
                        "content":[{"type":"reasoning_text","text":"raw reasoning sentinel"}]},
                    {"type":"new_provider_item", "encrypted_content":"opaque future sentinel"},
                    {"type":"message", "role":"assistant", "content":[{"type":"output_text","text":"Done."}]}
                ]
            }
        }))
        .unwrap();
        Ok(ev_provider::Response {
            message,
            stats: ev_provider::Stats {
                first_output: Duration::from_millis(4321),
                ..ev_provider::Stats::default()
            },
            ..ev_provider::Response::default()
        })
    }
}

async fn reasoning_turn(summary: Option<&'static str>) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let root = tempfile::tempdir().unwrap();
    let mut app = test_app(&root);
    let journals = root.path().join("sessions");
    let mut config = ev_session::Config::new(journals.clone());
    config.user_home = root.path().into();
    config.config_directory = root.path().join("home");
    config.runtime = Some(std::sync::Arc::new(ReasoningFixture(summary)));
    app.shared_mut().sessions = std::sync::Arc::new(ev_session::Manager::open(config).unwrap());
    let id = session_id();
    let session = app
        .sessions
        .create(
            &id,
            root.path().to_str().unwrap(),
            Vec::new(),
            Settings {
                provider: "test".into(),
                model: "test-model".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    let body = events(app.clone(), id.clone(), 0, EventView::Compact)
        .await
        .unwrap()
        .into_body();
    let full_body = events(app.clone(), id.clone(), 0, EventView::Full)
        .await
        .unwrap()
        .into_body();
    session
        .submit(
            "client",
            ev_protocol::Input {
                id: ev_session::new_id(),
                text: "Answer this.".into(),
                mode: "queue".into(),
                ..ev_protocol::Input::default()
            },
        )
        .unwrap();
    let (live, full_live) = tokio::join!(through_turn(body), through_turn(full_body));
    let full = replay(&app, &id, "").await;
    let journal = std::fs::read(journals.join(format!("{id}.jsonl"))).unwrap();
    let compact = replay(&app, &id, "?view=compact").await;
    for (live, replay) in [(&live, &compact), (&full_live, &full)] {
        assert_eq!(
            records(live)
                .filter(|event| event["seq"].is_u64())
                .collect::<Vec<_>>(),
            records(replay).collect::<Vec<_>>()
        );
    }
    app.sessions.shutdown().unwrap();
    (journal, compact, full)
}

async fn through_turn(mut body: Body) -> Vec<u8> {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut live = Vec::new();
        while !records(&live).any(|event| event["type"] == "turn.end") {
            let frame = body.frame().await.unwrap().unwrap();
            live.extend_from_slice(&frame.into_data().unwrap());
        }
        live
    })
    .await
    .unwrap()
}

fn assert_reasoning(bytes: &[u8], summary: Option<&str>) {
    let events: Vec<_> = records(bytes).collect();
    let start = events
        .iter()
        .find(|event| event["type"] == "turn.start")
        .unwrap();
    let message = events
        .iter()
        .find(|event| event["message"]["role"] == "assistant")
        .unwrap();
    let reasoning: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "reasoning")
        .collect();
    assert_eq!(reasoning.len(), 1, "one reasoning item per call");
    let mut expected = json!({"turn":start["turn_start"]["id"], "duration_ms":4321});
    if let Some(text) = summary {
        expected["text"] = json!(text);
    }
    assert_eq!(reasoning[0]["reasoning"], expected);
    assert!(reasoning[0]["seq"].as_u64() < message["seq"].as_u64());
}

#[tokio::test]
async fn reasoning_summary_and_time_are_journaled_and_compact() {
    let summary = Some("I checked the fixture.");
    let (journal, compact, _) = reasoning_turn(summary).await;
    assert_reasoning(&journal, summary);
    assert_reasoning(&compact, summary);
}

#[tokio::test]
async fn reasoning_without_summary_still_has_time() {
    let (journal, compact, _) = reasoning_turn(None).await;
    assert_reasoning(&journal, None);
    assert_reasoning(&compact, None);
}

#[tokio::test]
async fn encrypted_reasoning_stays_in_the_journal() {
    let (journal, compact, full) = reasoning_turn(Some("Readable summary.")).await;
    assert!(str::from_utf8(&journal).unwrap().contains(CIPHERTEXT));
    assert!(!str::from_utf8(&compact).unwrap().contains(CIPHERTEXT));
    let full = str::from_utf8(&full).unwrap();
    for private in [
        CIPHERTEXT,
        "raw reasoning sentinel",
        "opaque future sentinel",
    ] {
        assert!(!full.contains(private));
    }
}

#[test]
fn replay_omits_encrypted_checkpoints_without_changing_other_lines() {
    let record = br#"{"type":"compact","seq":2,"compact":{"start":1,"replay":{"items":[{"type":"compaction","encrypted_\u0063ontent":"private checkpoint"}]}}}
{ "type": "meta", "seq": 3 }
"#;
    for view in [EventView::Full, EventView::Compact] {
        let projected = project_lines(record, view, &Matchers::new())
            .unwrap()
            .unwrap();
        assert_eq!(
            records(&projected).next().unwrap(),
            json!({"type":"compact","seq":2,"compact":{"start":1}})
        );
        assert!(projected.ends_with(b"{ \"type\": \"meta\", \"seq\": 3 }\n"));
    }
}

#[test]
fn compact_replay_reads_only_records_with_a_replay_or_an_edit() {
    let matchers = Matchers::new();
    // nothing the compact view changes: the piece passes through as logged
    let plain = br#"{"type":"message","seq":4,"message":{"role":"assistant","text":"done"}}
{"type":"meta","seq":5,"meta":{"title":"t"}}
"#;
    assert_eq!(
        project_lines(plain, EventView::Compact, &matchers).unwrap(),
        None
    );
    // each ordinary record is skipped without decoding, also beside one
    // that is projected in the same piece
    let ordinary = br#"{"type":"message","seq":5,"message":{"role":"assistant","text":"done"}}"#;
    assert!(!matchers.may_project(ordinary, EventView::Compact));
    let edit =
        br#"{"type":"message","seq":6,"message":{"facts":{"edit":{"path":"a","before":"x"}}}}"#;
    let mut mixed = ordinary.to_vec();
    mixed.push(b'\n');
    mixed.extend_from_slice(edit);
    mixed.push(b'\n');
    assert!(matchers.may_project(&mixed, EventView::Compact));
    let projected = project_lines(&mixed, EventView::Compact, &matchers)
        .unwrap()
        .expect("the edit is projected");
    assert!(
        projected.starts_with(ordinary),
        "the ordinary record passes through as logged"
    );
    // an edit's contents are dropped, its path kept, also when the key is
    // spelled with an escape
    for record in [
        br#"{"type":"message","seq":6,"message":{"facts":{"edit":{"path":"a","before":"x"}}}}"#
            .as_slice(),
        br#"{"type":"message","seq":6,"message":{"facts":{"\u0065dit":{"path":"a","before":"x"}}}}"#
            .as_slice(),
    ] {
        let mut line = record.to_vec();
        line.push(b'\n');
        let projected = project_lines(&line, EventView::Compact, &matchers)
            .unwrap()
            .expect("the edit is projected");
        let event = records(&projected).next().unwrap();
        assert_eq!(event["message"]["facts"]["edit"], json!({"path": "a"}));
    }
}

#[tokio::test]
async fn compact_live_keeps_path_and_proposal_without_advancing_past_a_gap() {
    let (_root, app, session) = fixture();
    let subscription = session.subscribe_passive(1).unwrap();
    let event = json!({"type":"message","seq":2,"message":{"replay":{"items":[1]},"facts":{
        "edit":{"path":"note", "before":"old", "after":"new", "added":1}, "proposal":{"version":4}
    }}});
    let first = ev_session::Published {
        line: Bytes::from(line(&event).unwrap()),
        event: std::sync::Arc::new(event.clone()),
    };
    title(&session, "later"); // queues a transient control frame, then a record with seq 2
    let mut cursor = 1;
    let (compact, in_order) = forward(
        &subscription,
        first.clone(),
        &mut cursor,
        EventView::Compact,
    );
    let mut sent = records(&compact);
    assert_eq!(
        sent.next().unwrap(),
        json!({"type":"message","seq":2,"message":{"facts":{
            "edit":{"path":"note"}, "proposal":{"version":4}
        }}})
    );
    assert_eq!(sent.next().unwrap()["type"], "control");
    assert!(sent.next().is_none());
    assert!(!in_order);
    assert_eq!(cursor, 2);

    let mut cursor = 1;
    let (full, in_order) = forward(&subscription, first.clone(), &mut cursor, EventView::Full);
    assert_eq!(full, first.line);
    assert!(in_order);
    assert_eq!(cursor, 2);
    drop(subscription);
    app.sessions.shutdown().unwrap();
}

/// The decoded projection of `line`, as the stream made it before reading
/// records as members.
fn decoded(line: &[u8], view: EventView) -> Option<Value> {
    let mut event: Value = serde_json::from_slice(line).unwrap();
    needs_projection(&event, view).then(|| {
        project_event(&mut event, view);
        event
    })
}

/// The projection of `line` read as members, parsed, or `Err` where it
/// takes the decoded path.
fn raw(line: &[u8], view: EventView) -> Result<Option<Value>, ()> {
    let plan = super::raw::plan(line, view).map_err(|_| ())?;
    Ok(plan.map(|plan| {
        let mut out = Vec::new();
        plan.write(&mut out).unwrap();
        serde_json::from_slice(&out).unwrap()
    }))
}

#[test]
fn records_a_decoded_record_reads_otherwise_take_the_decoded_path() {
    // a key twice that matters takes the decoded projection, which keeps
    // the last; one that does not still projects as decoding would.
    let mut fallbacks = 0;
    for line in [
        r#"{"type":"message","type":"meta","message":{"replay":{}}}"#,
        r#"{"type":"message","message":{"replay":{"items":[{"type":"reasoning","type":"message"}]}}}"#,
        r#"{"type":"message","message":{"facts":{"edit":{"path":"a","path":"b"}}}}"#,
    ] {
        for view in [EventView::Full, EventView::Compact] {
            match raw(line.as_bytes(), view) {
                Ok(actual) => {
                    assert_eq!(actual, decoded(line.as_bytes(), view), "{view:?}: {line}");
                }
                Err(()) => fallbacks += 1,
            }
        }
    }
    // the type twice in both views, an item's in the full view, a path in
    // the compact one.
    assert_eq!(fallbacks, 4);
    // an object keyed by one of serde_json's private tokens is a number or
    // raw JSON to a decoded record, so such a record is decoded, failing
    // as it always has.
    for line in [
        r#"{"type":"message","message":{"$serde_json::private::Number":"1","replay":{}}}"#,
        r#"{"type":"message","message":{"\u0024serde_json::private::RawValue":"1","replay":{}}}"#,
        r#"{"type":"message","message":{"facts":{"edit":{"$serde_json::private::Number":"1"}}}}"#,
    ] {
        for view in [EventView::Full, EventView::Compact] {
            assert_eq!(raw(line.as_bytes(), view), Err(()), "{line}");
        }
    }
    // a wide object is checked for repeats by sorting, not pair by pair.
    let wide = |repeat: bool| {
        let mut message: Vec<String> = (0..40).map(|n| format!(r#""k{n}":{n}"#)).collect();
        if repeat {
            message.push(r#""k7":0"#.to_owned());
        }
        message.push(r#""replay":{"items":[{"type":"reasoning"}]}"#.to_owned());
        format!(
            r#"{{"type":"message","message":{{{}}}}}"#,
            message.join(",")
        )
    };
    assert_eq!(raw(wide(true).as_bytes(), EventView::Full), Err(()));
    let distinct = wide(false);
    let projected = decoded(distinct.as_bytes(), EventView::Full);
    assert!(projected.is_some());
    assert_eq!(raw(distinct.as_bytes(), EventView::Full), Ok(projected));
    let marked =
        br#"{"type":"message","message":{"$serde_json::private::Number":"1","replay":{}}}"#;
    assert!(project_lines(marked, EventView::Compact, &Matchers::new()).is_err());
}

#[test]
fn records_read_as_members_project_as_decoded_records_do() {
    let mut lines: Vec<String> = [
        // a replay with an item only a model reads back, or without one.
        r#"{"type":"message","seq":1,"message":{"role":"assistant","text":"a","replay":{"items":[{"type":"message"},{"type":"reasoning","summary":[]}]}}}"#,
        r#"{"type":"message","seq":2,"message":{"text":"a","replay":{"items":[{"type":"message","text":"b"}]}}}"#,
        r#"{"type":"message","seq":3,"message":{"replay":{"items":[{"type":"function_call","encrypted_content":null}]}}}"#,
        r#"{"type":"message","seq":4,"message":{"replay":{"items":[1,"reasoning",[{"type":"reasoning"}]]}}}"#,
        r#"{"type":"message","seq":5,"message":{"replay":{"items":{"type":"reasoning"}}}}"#,
        r#"{"type":"message","seq":6,"message":{"replay":"reasoning"}}"#,
        r#"{"type":"message","seq":7,"message":{"replay":null}}"#,
        r#"{"type":"message","seq":8,"message":"replay"}"#,
        r#"{"type":"compact","seq":9,"compact":{"summary":"s","replay":{"items":[{"type":"compaction","encrypted_content":"x"}]}}}"#,
        r#"{"type":"compact","seq":10,"compact":{"summary":"s","replay":{"items":[{"type":"message"}]}}}"#,
        r#"{"type":"compact","seq":11,"compact":[{"replay":{"items":[{"type":"reasoning"}]}}]}"#,
        // a checkpoint summary alone, which the prefilter must also let in.
        r#"{"type":"message","seq":23,"message":{"replay":{"items":[{"type":"compaction_summary","text":"s"}]}}}"#,
        r#"{"type":"compact","seq":24,"compact":{"replay":{"items":[{"type":"compaction_summary"}]}}}"#,
        // an edit keeps only its path in the compact view.
        r#"{"type":"message","seq":12,"message":{"facts":{"edit":{"path":"a","before":"x","after":"y"},"other":1}}}"#,
        r#"{"type":"message","seq":13,"message":{"facts":{"edit":{"path":"a"}}}}"#,
        r#"{"type":"message","seq":14,"message":{"facts":{"edit":"a"}}}"#,
        r#"{"type":"message","seq":15,"message":{"facts":["edit"],"replay":{}}}"#,
        r#"{"type":"message","seq":16,"message":{"facts":{"edit":{"before":"x"}},"replay":{"items":[]}}}"#,
        // escapes in keys, in the type, and in values kept as written.
        r#"{"type":"message","seq":17,"message":{"edit":1,"facts":{"edit":{"path":"é\n","before":"\"q\""}}}}"#,
        r#"{"type":"message","seq":18,"message":{"text":"😀 \\ \/","replay":{"items":[{"type":"reasoning"}]}}}"#,
        // spacing, other types, numbers kept exactly.
        "{ \"type\" : \"message\" , \"seq\" : 19 , \"message\" : { \"n\" : 1.000000000000000000001 , \"replay\" : { \"items\" : [ { \"type\" : \"reasoning\" } ] } } }",
        r#"{"type":"meta","seq":20,"message":{"replay":{"items":[{"type":"reasoning"}]}}}"#,
        r#"{"seq":21,"message":{"replay":{"items":[{"type":"reasoning"}]}}}"#,
        r#"{"type":1,"seq":22}"#,
    ]
    .map(str::to_owned)
    .into();
    lines.extend(
        include_str!("tool-preambles.jsonl")
            .lines()
            .map(str::to_owned),
    );
    for line in &lines {
        for view in [EventView::Full, EventView::Compact] {
            let expected = decoded(line.as_bytes(), view);
            assert_eq!(raw(line.as_bytes(), view), Ok(expected), "{view:?}: {line}");
        }
    }
    let piece = lines.join("\n") + "\n";
    let matchers = Matchers::new();
    for view in [EventView::Full, EventView::Compact] {
        let projected = project_lines(piece.as_bytes(), view, &matchers).unwrap();
        let projected = projected.as_deref().unwrap_or(piece.as_bytes());
        let expected: Vec<Value> = lines
            .iter()
            .map(|line| {
                decoded(line.as_bytes(), view)
                    .unwrap_or_else(|| serde_json::from_str(line).unwrap())
            })
            .collect();
        assert_eq!(records(projected).collect::<Vec<_>>(), expected, "{view:?}");
    }
    for summary in [r#""seq":23"#, r#""seq":24"#] {
        let line = lines.iter().find(|line| line.contains(summary)).unwrap();
        assert!(
            matchers.may_project(line.as_bytes(), EventView::Full),
            "{line}"
        );
        assert!(
            decoded(line.as_bytes(), EventView::Full).is_some(),
            "{line}"
        );
    }
}

/// A reopen reuses what earlier opens projected only while it still
/// holds: from a later cursor, after the journal grew, and not once a
/// replaced journal starts another lineage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kept_projections_follow_growth_and_lineage() {
    let compact = |records: &[Value]| -> Vec<Value> {
        let mut records = records.to_vec();
        for event in &mut records {
            if let Some(message) = event.get_mut("message").and_then(Value::as_object_mut) {
                message.remove("replay");
                if let Some(edit) = message.get_mut("facts").and_then(|f| f.get_mut("edit")) {
                    *edit = json!({"path":edit["path"]});
                }
            }
        }
        records
    };
    let root = tempfile::tempdir().unwrap();
    let app = test_app(&root);
    let fixture = include_bytes!("../../../../ev-protocol/tests/fixtures/multiturn.jsonl");
    let id = records(fixture).next().unwrap()["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let journals = app.config.state_dir.join("sessions");
    std::fs::create_dir_all(&journals).unwrap();
    let path = journals.join(format!("{id}.jsonl"));
    // the first turn: an open session, which loads to recover the input
    // it left queued.
    let lines: Vec<&[u8]> = fixture.split_inclusive(|&b| b == b'\n').collect();
    let first = 1 + lines
        .iter()
        .position(|line| serde_json::from_slice::<Value>(line).unwrap()["type"] == "turn.end")
        .unwrap();
    std::fs::write(&path, lines[..first].concat()).unwrap();
    // what the journal holds now, as the compact view shows it.
    let journal = || compact(&records(&std::fs::read(&path).unwrap()).collect::<Vec<_>>());
    let opened = |query: &'static str| {
        let (app, id) = (app.clone(), id.clone());
        async move { records(&replay(&app, &id, query).await).collect::<Vec<_>>() }
    };
    // a later cursor keeps nothing; the first open from 0 keeps all.
    assert_eq!(opened("?after=5&view=compact").await, journal()[5..]);
    assert_eq!(opened("?view=compact").await, journal());
    // titles append to the loaded session: a reopen reuses the kept
    // records and projects the new ones.
    let session = app.sessions.get(&id).unwrap();
    let before = journal().len();
    super::title(&session, "kept-a");
    super::title(&session, "kept-b");
    let grown = journal();
    assert!(
        grown.len() > before,
        "{} records, then {}",
        before,
        grown.len()
    );
    assert_eq!(opened("?view=compact").await, grown);
    assert_eq!(opened("?after=10&view=compact").await, grown[10..]);
    drop(session);
    while !app.sessions.loaded_infos().is_empty() {
        app.sessions.unload_idle(Duration::ZERO);
    }
    // a journal replaced by another file is another lineage: here one
    // with a replay where the kept projections pass the record as logged.
    let mut replaced: Vec<Value> = records(&std::fs::read(&path).unwrap()).collect();
    let changed = replaced
        .iter()
        .position(|event| event["message"]["role"] == "assistant")
        .unwrap();
    replaced[changed]["message"]["replay"] = json!({"items":[{"type":"message"}]});
    let mut bytes = Vec::new();
    for record in &replaced {
        serde_json::to_writer(&mut bytes, record).unwrap();
        bytes.push(b'\n');
    }
    let temporary = journals.join("replacement");
    std::fs::write(&temporary, bytes).unwrap();
    std::fs::rename(&temporary, &path).unwrap();
    assert_eq!(opened("?view=compact").await, compact(&replaced));
    app.sessions.shutdown().unwrap();
}
