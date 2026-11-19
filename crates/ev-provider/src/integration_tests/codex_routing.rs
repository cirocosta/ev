use super::*;

fn login(home: &Path, account: &str, user: &str, generation: u32) -> String {
    login_with(home, account, Some(user), None, generation)
}

fn login_with(
    home: &Path,
    account: &str,
    user: Option<&str>,
    owner: Option<&str>,
    generation: u32,
) -> String {
    login_with_id_token(home, account, user, owner, generation, None)
}

fn fixture_jwt(claims: &Value) -> String {
    format!(
        "a.{}.c",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap())
    )
}

fn login_with_id_token(
    home: &Path,
    account: &str,
    user: Option<&str>,
    owner: Option<&str>,
    generation: u32,
    id_token: Option<&str>,
) -> String {
    let mut claims = json!({
        "exp": chrono::Utc::now().timestamp() + 3600,
        "generation": generation,
        "sub": "oauth-subject",
        "https://api.openai.com/auth": {"chatgpt_account_id": account},
    });
    if let Some(user) = user {
        claims["https://api.openai.com/auth"]["chatgpt_user_id"] = json!(user);
    }
    let token = fixture_jwt(&claims);
    write_login(home, account, &token, owner, id_token);
    token
}

fn write_login(
    home: &Path,
    account: &str,
    token: &str,
    owner: Option<&str>,
    id_token: Option<&str>,
) {
    auth::replace(
        &home.join("auth.json"),
        &serde_json::to_vec(
            &json!({"tokens":{"access_token":token,"account_id":account,"login_owner_id":owner,"id_token":id_token}}),
        )
        .unwrap(),
    )
    .unwrap();
}

fn header<'a>(raw: &'a str, key: &str) -> Option<&'a str> {
    let (head, _) = raw.split_once("\r\n\r\n").unwrap();
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(name, value)| name.eq_ignore_ascii_case(key).then(|| value.trim()))
}

fn done() -> String {
    event(json!({
        "type":"response.completed",
        "response":{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}]},
    }))
}

#[test]
fn route_follows_the_owning_turn_and_account() {
    let first_home = tempfile::tempdir().unwrap();
    let second_home = tempfile::tempdir().unwrap();
    let tool = event(json!({
        "type":"response.completed",
        "response":{"output":[{"type":"function_call","call_id":"tool","name":"read","arguments":"{}"}]},
    }));
    let (endpoint, worker, count) = server_with_headers(vec![
        (200, "x-codex-turn-state: first-route\r\n", tool),
        (200, "x-codex-turn-state: second-route\r\n", done()),
        (200, "x-codex-turn-state: ignored-route\r\n", checkpoint()),
        (200, "", done()),
        (200, "", done()),
        (200, "", done()),
    ]);
    let first = codex_fixture(&first_home, &endpoint);
    let second = codex_fixture(&second_home, &endpoint);
    let original = login_with(
        first_home.path(),
        "one",
        Some("alice"),
        Some("login-one"),
        1,
    );
    login(second_home.path(), "two", "bob", 1);
    let request = Request {
        session: "source-session".into(),
        cache_key: "cache-owner".into(),
        ..Request::default()
    };
    let other = Request {
        session: "other-session".into(),
        cache_key: "other-cache".into(),
        ..Request::default()
    };
    let cancel = AtomicBool::new(false);
    let complete = |provider: &codex::Codex, request: &Request| {
        provider.complete(request, &cancel, &mut |_| {})
    };
    let first_reply = complete(&first, &request).unwrap().message;
    assert_eq!(first_reply.tool_calls[0].id, "tool");
    complete(&second, &other).unwrap();
    // The explicit user claim can disappear as the same login refreshes.
    let rotated = login_with(first_home.path(), "one", None, Some("login-one"), 2);
    first.compact(&request, &cancel, &mut |_| {}).unwrap();
    complete(&second, &other).unwrap();
    let followup = Request {
        messages: vec![
            Arc::new(first_reply),
            Arc::new(Message {
                role: "tool".into(),
                tool_call_id: "tool".into(),
                text: "tool result".into(),
                ..Message::default()
            }),
        ],
        ..request.clone()
    };
    complete(&first, &followup).unwrap();

    // An account switch, or a different user in the same workspace, ends
    // the automatic follow-up before any credentials or history are sent.
    for (account, user, login_id) in [
        ("two", "alice", "login-one"),
        ("one", "bob", "login-one"),
        ("one", "alice", "other-login"),
    ] {
        login_with(first_home.path(), account, Some(user), Some(login_id), 3);
        let error = complete(&first, &followup).unwrap_err();
        assert!(matches!(error.cause(), Error::Credentials(_)), "{error}");
        assert!(error.to_string().contains("start a new turn"), "{error}");
        assert_eq!(count.load(Ordering::Acquire), 5);
    }

    let next_turn = codex_fixture(&first_home, &endpoint);
    login(first_home.path(), "two", "bob", 3);
    complete(&next_turn, &request).unwrap();
    let raw = worker.join().unwrap();
    assert_eq!(raw.len(), 6);
    let sent: Vec<_> = raw
        .iter()
        .map(|raw| std::str::from_utf8(raw).unwrap())
        .collect();
    let expected = [
        (None, &request, "one"),
        (None, &other, "two"),
        (Some("first-route"), &request, "one"),
        (Some("second-route"), &other, "two"),
        (Some("first-route"), &request, "one"),
        (None, &request, "two"),
    ];
    for (raw, (route, request, account)) in sent.iter().zip(expected) {
        assert_eq!(header(raw, "x-codex-turn-state"), route);
        assert_eq!(header(raw, "chatgpt-account-id"), Some(account));
        assert_eq!(header(raw, "session-id"), Some(request.session.as_str()));
        let (_, body) = raw.split_once("\r\n\r\n").unwrap();
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["prompt_cache_key"], request.cache_key);
    }
    assert_eq!(
        header(sent[0], "authorization"),
        Some(format!("Bearer {original}").as_str())
    );
    assert_eq!(
        header(sent[2], "authorization"),
        Some(format!("Bearer {rotated}").as_str())
    );
    assert!(sent[2].contains("compaction_trigger"));
    assert!(sent[4].contains("function_call_output"));
}

#[test]
fn legacy_rotation_needs_more_than_a_workspace_and_generic_subject() {
    let home = tempfile::tempdir().unwrap();
    let (endpoint, worker, count) = server_with_headers(vec![
        (200, "x-codex-turn-state: legacy-route\r\n", done()),
        (200, "", done()),
        (200, "", done()),
    ]);
    let provider = codex_fixture(&home, &endpoint);
    let next = codex_fixture(&home, &endpoint);
    login_with(home.path(), "one", None, None, 1);
    let complete = |provider: &codex::Codex| {
        provider.complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
    };
    complete(&provider).unwrap();
    complete(&provider).unwrap();

    login_with_id_token(home.path(), "one", None, None, 2, Some("malformed"));
    let error = complete(&provider).unwrap_err();
    assert!(matches!(error.cause(), Error::Credentials(_)), "{error}");
    assert_eq!(count.load(Ordering::Acquire), 2);
    complete(&next).unwrap();
    let raw = worker.join().unwrap();
    for (request, route) in raw.iter().zip([None, Some("legacy-route"), None]) {
        assert_eq!(
            header(std::str::from_utf8(request).unwrap(), "x-codex-turn-state"),
            route,
        );
    }
}

#[test]
fn legacy_id_token_proves_rotation_and_rejects_conflicting_users() {
    let home = tempfile::tempdir().unwrap();
    let (endpoint, worker, count) = server_with_headers(vec![
        (200, "x-codex-turn-state: legacy-route\r\n", done()),
        (200, "", done()),
        (200, "", done()),
        (200, "", done()),
        (200, "", done()),
    ]);
    let active = codex_fixture(&home, &endpoint);
    let next = codex_fixture(&home, &endpoint);
    let complete = |provider: &codex::Codex| {
        provider.complete(&Request::default(), &AtomicBool::new(false), &mut |_| {})
    };
    let alice = fixture_jwt(&json!({
        "https://api.openai.com/auth": {"chatgpt_user_id": "alice"}
    }));
    let bob = fixture_jwt(&json!({
        "https://api.openai.com/auth": {"user_id": "bob"}
    }));
    let original = login_with(home.path(), "one", None, None, 1);
    complete(&active).unwrap();
    write_login(home.path(), "one", &original, None, Some(&alice));
    complete(&active).unwrap();
    let rotated = login_with_id_token(home.path(), "one", None, None, 2, Some(&alice));
    complete(&active).unwrap();
    write_login(home.path(), "one", &rotated, None, Some("malformed"));
    complete(&active).unwrap();

    login_with_id_token(home.path(), "one", None, None, 3, Some(&bob));
    let error = complete(&active).unwrap_err();
    assert!(matches!(error.cause(), Error::Credentials(_)), "{error}");
    assert_eq!(count.load(Ordering::Acquire), 4);
    login_with_id_token(home.path(), "one", Some("alice"), None, 4, Some(&bob));
    let error = complete(&next).unwrap_err();
    assert!(matches!(error.cause(), Error::Credentials(_)), "{error}");
    assert_eq!(count.load(Ordering::Acquire), 4);

    login_with_id_token(home.path(), "one", None, None, 5, Some(&bob));
    complete(&next).unwrap();
    let raw = worker.join().unwrap();
    assert_eq!(raw.len(), 5);
    let sent = std::str::from_utf8(&raw[2]).unwrap();
    assert_eq!(header(sent, "x-codex-turn-state"), Some("legacy-route"));
    assert_eq!(
        header(sent, "authorization"),
        Some(format!("Bearer {rotated}").as_str()),
    );
    let fresh = std::str::from_utf8(&raw[4]).unwrap();
    assert_eq!(header(fresh, "x-codex-turn-state"), None);
}

#[test]
fn route_is_captured_before_sse_retries_and_redacted_in_errors() {
    let home = tempfile::tempdir().unwrap();
    let failed = event(json!({
        "type":"response.failed",
        "response":{
            "error":{"code":"server_error","message":"temporary stream failure accepted-route"},
            "usage":{"input_tokens":3,"output_tokens":1}
        },
    }));
    let (endpoint, worker, _) = server_with_headers(vec![
        (
            503,
            "x-codex-turn-state: refused-route\r\n",
            r#"{"error":{"message":"temporary HTTP failure refused-route"}}"#.into(),
        ),
        (200, "x-codex-turn-state: accepted-route\r\n", failed),
        (200, "", done()),
        (
            403,
            "x-codex-turn-state: error-route\r\nx-request-id: request-accepted-route\r\n",
            r#"{"error":{"code":"error-route","message":"forbidden accepted-route"}}"#.into(),
        ),
    ]);
    let provider = codex_fixture(&home, &endpoint);
    let cancel = AtomicBool::new(false);
    let request = Request::default();
    let mut retries = Vec::new();
    let response = provider
        .complete(&request, &cancel, &mut |progress| {
            if let Progress::Retry { error, .. } = progress {
                retries.push(error);
            }
        })
        .unwrap();
    assert_eq!(response.message.text, "done");
    assert_eq!(retries.len(), 2);
    assert!(retries[0].contains("temporary HTTP failure [redacted]"));
    assert!(retries[1].contains("temporary stream failure [redacted]"));
    let error = provider
        .complete(&request, &cancel, &mut |_| {})
        .unwrap_err()
        .to_string();
    assert!(!error.contains("accepted-route"), "{error}");
    assert!(!error.contains("error-route"), "{error}");
    assert!(error.contains("request-[redacted]"), "{error}");
    let routes: Vec<_> = worker
        .join()
        .unwrap()
        .into_iter()
        .map(|raw| {
            header(std::str::from_utf8(&raw).unwrap(), "x-codex-turn-state").map(str::to_owned)
        })
        .collect();
    assert_eq!(
        routes,
        [
            None,
            None,
            Some("accepted-route".into()),
            Some("accepted-route".into())
        ],
    );
}

#[test]
fn account_switch_during_retry_does_not_send_and_keeps_usage() {
    let home = tempfile::tempdir().unwrap();
    let failed = event(json!({
        "type":"response.failed",
        "response":{
            "error":{"code":"server_error","message":"temporary stream failure"},
            "usage":{"input_tokens":3,"output_tokens":1}
        },
    }));
    let (endpoint, worker, count) = server(vec![(200, failed), (200, done())]);
    let provider = codex_fixture(&home, &endpoint);
    login(home.path(), "one", "alice", 1);
    let cancel = AtomicBool::new(false);
    let request = Request::default();
    let error = provider
        .complete(&request, &cancel, &mut |progress| {
            if matches!(progress, Progress::Retry { .. }) {
                login(home.path(), "two", "bob", 1);
            }
        })
        .unwrap_err();
    assert!(matches!(error.cause(), Error::Credentials(_)), "{error}");
    assert_eq!(error.usage().input_tokens, 3);
    assert_eq!(error.usage().output_tokens, 1);
    assert_eq!(count.load(Ordering::Acquire), 1);
    // The unused response remains available to a new turn.
    let next = codex_fixture(&home, &endpoint);
    login(home.path(), "two", "bob", 1);
    next.complete(&request, &cancel, &mut |_| {}).unwrap();
    assert_eq!(worker.join().unwrap().len(), 2);
}

#[test]
fn compression_fallback_rechecks_the_owner_and_keeps_the_compaction_route() {
    let _compression = start_codex_compression_test();
    for account in ["one", "two"] {
        codex::allow_compression();
        let home = tempfile::tempdir().unwrap();
        let auth_home = home.path().to_path_buf();
        let (endpoint, worker, count) = server_before_reply(
            vec![
                (200, "x-codex-turn-state: compact-route\r\n", checkpoint()),
                (415, "x-codex-turn-state: refused-route\r\n", "{}".into()),
                (200, "", done()),
            ],
            move |index| {
                if index == 1 {
                    login_with(&auth_home, account, Some("alice"), Some("login-one"), 2);
                }
            },
        );
        let provider = codex_fixture(&home, &endpoint);
        let next = codex_fixture(&home, &endpoint);
        let original = login_with(home.path(), "one", None, Some("login-one"), 1);
        let cancel = AtomicBool::new(false);
        let request = Request {
            session: "session".into(),
            cache_key: "cache".into(),
            ..Request::default()
        };
        provider.compact(&request, &cancel, &mut |_| {}).unwrap();
        let long = Request {
            instructions: "a long instruction file ".repeat(4096),
            ..request.clone()
        };
        let result = provider.complete(&long, &cancel, &mut |_| {});
        let switched = account != "one";
        if switched {
            let error = result.unwrap_err();
            assert!(matches!(error.cause(), Error::Credentials(_)), "{error}");
            assert_eq!(count.load(Ordering::Acquire), 2);
            // The remaining fixture response belongs to the fresh turn.
            next.complete(&request, &cancel, &mut |_| {}).unwrap();
        } else {
            assert_eq!(result.unwrap().message.text, "done");
        }

        let rotated = auth::CodexAuth {
            codex_home: home.path().to_path_buf(),
        }
        .credentials(false, &cancel)
        .unwrap()
        .token;
        let raw = worker.join().unwrap();
        let [compact, compressed, plain] = raw.as_slice() else {
            panic!("expected three requests, got {}", raw.len());
        };
        let compact_http = String::from_utf8_lossy(compact);
        let compressed_http = String::from_utf8_lossy(compressed);
        let plain_http = std::str::from_utf8(plain).unwrap();
        assert_eq!(header(&compact_http, "x-codex-turn-state"), None);
        assert_eq!(header(&compressed_http, "content-encoding"), Some("zstd"));
        assert_eq!(
            header(&compressed_http, "x-codex-turn-state"),
            Some("compact-route"),
        );
        assert_eq!(
            header(&compressed_http, "authorization"),
            Some(format!("Bearer {original}").as_str()),
        );
        assert_eq!(header(plain_http, "content-encoding"), None);
        assert_eq!(
            header(plain_http, "x-codex-turn-state"),
            (!switched).then_some("compact-route"),
        );
        assert_eq!(header(plain_http, "chatgpt-account-id"), Some(account));
        assert_eq!(
            header(plain_http, "authorization"),
            Some(format!("Bearer {rotated}").as_str()),
        );
        if !switched {
            let body_start = compressed
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .unwrap()
                + 4;
            let decompressed = zstd::decode_all(&compressed[body_start..]).unwrap();
            let (_, plain_body) = plain_http.split_once("\r\n\r\n").unwrap();
            assert_eq!(decompressed, plain_body.as_bytes());
        }
    }
}
