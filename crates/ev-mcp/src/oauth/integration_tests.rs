use super::*;
use std::{
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
fn read_request(stream: &mut TcpStream) -> (String, Vec<u8>) {
    // macOS inherits the listener's nonblocking mode on accepted streams.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut byte = [0; 1];
    while !bytes.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
    }
    let head = String::from_utf8(bytes).unwrap();
    let length = head
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .and_then(|v| v.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    (head, body)
}

const PATH: &str = "/.well-known/oauth-protected-resource/mcp";
const ROOT: &str = "/.well-known/oauth-protected-resource";

fn respond_to_discovery(listener: &TcpListener, path: &str, resource: Option<&str>, issuer: &str) {
    let mut stream = accept_request(listener, Instant::now() + Duration::from_secs(5));
    let (head, _) = read_request(&mut stream);
    assert_eq!(head.split_whitespace().nth(1), Some(path));
    let (status, body) = if let Some(name) = resource {
        let body = json!({"resource":name,"authorization_servers":[issuer]});
        ("200 OK", body.to_string())
    } else {
        ("404 Not Found", String::new())
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn find_issuer(endpoint: &str, replies: &[(&str, Option<&str>)]) -> (Result<String>, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let resource = format!("{origin}{endpoint}");
    let found = thread::scope(|scope| {
        let site = &origin;
        scope.spawn(move || {
            for &(path, answer) in replies {
                let reported = answer.map(|suffix| format!("{site}{suffix}"));
                respond_to_discovery(&listener, path, reported.as_deref(), "https://login.test");
            }
        });
        discover_issuer(&resource, &AtomicBool::new(false))
    });
    (found, origin)
}

fn accept_request(listener: &TcpListener, deadline: Instant) -> TcpStream {
    loop {
        match listener.accept() {
            Ok((stream, _)) => return stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(e) => panic!("waiting for OAuth fixture request: {e}"),
        }
    }
}

#[test]
fn resource_metadata_matches_the_discovery_location() {
    let found = find_issuer("/mcp", &[(PATH, Some("/mcp"))]).0.unwrap();
    assert_eq!(found, "https://login.test");
    for valid in ["/mcp", "", "/"] {
        let replies = [(PATH, None), (ROOT, Some(valid))];
        assert_eq!(
            find_issuer("/mcp", &replies).0.unwrap(),
            "https://login.test"
        );
    }
    // A mismatched document at the endpoint must not trigger fallback.
    for wrong in ["", "/", "/other"] {
        let err = find_issuer("/mcp", &[(PATH, Some(wrong))]).0.unwrap_err();
        assert_eq!(err.to_string(), "OAuth resource metadata mismatch");
    }
    let err = find_issuer("/mcp", &[(PATH, None), (ROOT, Some("/other"))])
        .0
        .unwrap_err();
    assert_eq!(err.to_string(), "OAuth resource metadata mismatch");
}

#[test]
fn missing_resource_metadata_tries_each_location_once() {
    let (found, origin) = find_issuer("/mcp", &[(PATH, None), (ROOT, None)]);
    assert_eq!(found.unwrap(), origin);
    let (found, origin) = find_issuer("/", &[(ROOT, None)]);
    assert_eq!(found.unwrap(), origin);
}

#[test]
fn pkce_login_rotating_refresh_and_logout_use_private_bound_credentials() {
    exercise_login(true);
}

#[test]
fn root_resource_metadata_keeps_the_full_mcp_audience() {
    exercise_login(false);
}

#[expect(
    clippy::too_many_lines,
    reason = "one end-to-end transaction verifies login, rotation, binding and removal"
)]
fn exercise_login(explicit_issuer: bool) {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        profile_dir: dir.path().join("profile"),
        workspace: dir.path().into(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let issuer = format!("http://{address}");
    let for_fixture = issuer.clone();
    let refreshes = Arc::new(AtomicUsize::new(0));
    let observed = refreshes.clone();
    let fixture = thread::spawn(move || {
        if !explicit_issuer {
            respond_to_discovery(&listener, PATH, None, &for_fixture);
            respond_to_discovery(&listener, ROOT, Some(&for_fixture), &for_fixture);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        for _ in 0..3 {
            let mut stream = accept_request(&listener, deadline);
            let (head, body) = read_request(&mut stream);
            let payload = if head.starts_with("GET ") {
                json!({"issuer":for_fixture,"authorization_endpoint":format!("{for_fixture}/authorize"),"token_endpoint":format!("{for_fixture}/token"),"code_challenge_methods_supported":["S256"]})
            } else {
                let values = url::form_urlencoded::parse(&body)
                    .into_owned()
                    .collect::<BTreeMap<_, _>>();
                assert_eq!(values["resource"], format!("{for_fixture}/mcp"));
                if values["grant_type"] == "authorization_code" {
                    assert_eq!(values["code"], "fixture-code");
                    assert_eq!(values["code_verifier"].len(), 43);
                    json!({"access_token":"first","token_type":"Bearer","refresh_token":"refresh-one","expires_in":1})
                } else {
                    assert_eq!(values["refresh_token"], "refresh-one");
                    observed.fetch_add(1, Ordering::SeqCst);
                    json!({"access_token":"second","token_type":"Bearer","refresh_token":"refresh-two","expires_in":3600})
                }
            };
            let body = payload.to_string();
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    let server = crate::Server {
        transport: "http".into(),
        url: format!("{issuer}/mcp"),
        oauth: Some(crate::OAuthConfig {
            client_id: "ev-fixture".into(),
            issuer: if explicit_issuer {
                issuer.clone()
            } else {
                String::new()
            },
            ..Default::default()
        }),
        ..Default::default()
    };
    config.save("local", server).unwrap();
    let auth = Auth {
        config: config.clone(),
        environment: BTreeMap::new(),
    };
    let cancel = AtomicBool::new(false);
    let (sender, receiver) = std::sync::mpsc::channel();
    auth.login_with_redirects(
        "local",
        &cancel,
        |address| {
            let url = url::Url::parse(address).unwrap();
            let values = url.query_pairs().into_owned().collect::<BTreeMap<_, _>>();
            assert_eq!(values["resource"], format!("{issuer}/mcp"));
            assert_eq!(values["code_challenge_method"], "S256");
            assert_eq!(values["code_challenge"].len(), 43);
            let mut redirect = url::Url::parse(&values["redirect_uri"]).unwrap();
            redirect
                .query_pairs_mut()
                .append_pair("state", &values["state"])
                .append_pair("code", "fixture-code")
                .append_pair("iss", &issuer);
            sender.send(redirect.to_string()).unwrap();
            Ok(())
        },
        Some(&receiver),
    )
    .unwrap();
    let entry = config.list().unwrap().remove(0);
    let credential = auth.credentials(&entry, None, &cancel).unwrap();
    assert_eq!(credential.token, "second");
    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(
        auth.credentials(&entry, Some(&credential.login_id), &cancel)
            .unwrap()
            .token,
        "second"
    );
    let path = auth.path(&entry).unwrap();
    let mut record: Record = crate::decode(&read_bounded(&path, true).unwrap()).unwrap();
    assert_eq!(record.refresh_token, "refresh-two");
    record.login_id = "new-login".into();
    save_json(&path, &record).unwrap();
    assert!(
        auth.credentials(&entry, Some(&credential.login_id), &cancel)
            .is_err()
    );
    auth.logout("local", &cancel).unwrap();
    assert!(!path.exists());
    assert!(auth.credentials(&entry, None, &cancel).is_err());
    fixture.join().unwrap();
}
#[derive(Clone, Copy)]
enum Change {
    Logout,
    Expire,
    RefreshStatus(u16),
    RefreshUnreachable,
    Reject,
    RefreshAfterReject,
    RefreshScheduleWriteFails,
    RejectInitialize,
    RejectList,
    NewLogin,
    Disable,
}
#[test]
fn each_rpc_rechecks_oauth_generation_and_trust_after_catalog_response() {
    for change in [
        Change::Logout,
        Change::Expire,
        Change::NewLogin,
        Change::Disable,
    ] {
        guard_dispatch(change);
    }
}
#[test]
fn oauth_call_rejection_recovers_after_signing_in() {
    guard_dispatch(Change::Reject);
}
#[test]
fn oauth_rejection_refreshes_next_turn_without_replaying_call() {
    guard_dispatch(Change::RefreshAfterReject);
}
#[test]
fn oauth_rejection_reports_refresh_schedule_write_failure() {
    guard_dispatch(Change::RefreshScheduleWriteFails);
}
#[test]
fn oauth_initialize_rejection_suggests_signing_in() {
    guard_dispatch(Change::RejectInitialize);
}
#[test]
fn oauth_list_rejection_suggests_signing_in() {
    guard_dispatch(Change::RejectList);
}
#[test]
fn refused_refresh_suggests_signing_in() {
    guard_dispatch(Change::RefreshStatus(400));
}
#[test]
fn timed_out_refresh_does_not_suggest_signing_in() {
    guard_dispatch(Change::RefreshStatus(408));
}
#[test]
fn rate_limited_refresh_does_not_suggest_signing_in() {
    guard_dispatch(Change::RefreshStatus(429));
}
#[test]
fn unreachable_refresh_does_not_suggest_signing_in() {
    guard_dispatch(Change::RefreshUnreachable);
}
#[expect(
    clippy::too_many_lines,
    reason = "one protocol transaction controls the credential change between catalog and effect"
)]
fn guard_dispatch(change: Change) {
    use crate::Manager;
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        profile_dir: dir.path().join("profile"),
        workspace: dir.path().into(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let issuer = if matches!(change, Change::RefreshUnreachable) {
        "http://127.0.0.1:0".into()
    } else {
        format!("http://{address}")
    };
    config
        .save(
            "local",
            crate::Server {
                transport: "http".into(),
                url: format!("http://{address}/mcp"),
                oauth: Some(crate::OAuthConfig {
                    client_id: "fixture".into(),
                    issuer: issuer.clone(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let entry = config.list().unwrap().remove(0);
    let auth = Auth {
        config: config.clone(),
        environment: BTreeMap::new(),
    };
    let path = auth.path(&entry).unwrap();
    save_json(
        &path,
        &Record {
            login_id: "first-login".into(),
            binding: binding(&entry).unwrap(),
            client_id: "fixture".into(),
            issuer: issuer.clone(),
            token_url: format!("{issuer}/token"),
            access_token: "access-token".into(),
            refresh_token: if matches!(
                change,
                Change::RefreshStatus(_)
                    | Change::RefreshUnreachable
                    | Change::RefreshAfterReject
                    | Change::RefreshScheduleWriteFails
            ) {
                "refresh-token".into()
            } else {
                String::new()
            },
            expires_at: (!matches!(change, Change::RefreshAfterReject))
                .then(|| Utc::now() + chrono::Duration::hours(1)),
        },
    )
    .unwrap();
    let credential_path = path.clone();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopping = stop.clone();
    let effects = Arc::new(AtomicUsize::new(0));
    let observed = effects.clone();
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempted = attempts.clone();
    let refreshes = Arc::new(AtomicUsize::new(0));
    let token_requests = refreshes.clone();
    let changed_config = config.clone();
    let fixture = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut catalogs = 0;
        while !stopping.load(Ordering::Acquire) && Instant::now() < deadline {
            let (mut stream, _) = match listener.accept() {
                Ok(v) => v,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            let (head, body) = read_request(&mut stream);
            if head.starts_with("POST /token ") {
                if matches!(change, Change::RefreshAfterReject) {
                    token_requests.fetch_add(1, Ordering::SeqCst);
                    assert!(
                        String::from_utf8(body)
                            .unwrap()
                            .contains("refresh_token=refresh-token")
                    );
                    let body = r#"{"access_token":"new-access-token","token_type":"Bearer"}"#;
                    write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                    continue;
                }
                let Change::RefreshStatus(status) = change else {
                    panic!("unexpected refresh");
                };
                assert!(
                    String::from_utf8(body)
                        .unwrap()
                        .contains("grant_type=refresh_token")
                );
                write!(
                    stream,
                    "HTTP/1.1 {status} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                continue;
            }
            if head.starts_with("DELETE /mcp ") {
                write!(
                    stream,
                    "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                continue;
            }
            let head = head.to_ascii_lowercase();
            let old_token = head.contains("authorization: bearer access-token");
            assert!(
                old_token
                    || (matches!(change, Change::RefreshAfterReject)
                        && head.contains("authorization: bearer new-access-token"))
            );

            let request: Value = serde_json::from_slice(&body).unwrap();
            let method = request["method"].as_str().unwrap();
            if matches!(change, Change::RefreshAfterReject) && attempted.load(Ordering::SeqCst) != 0
            {
                assert!(head.contains("authorization: bearer new-access-token"));
            }
            if method == "tools/call" {
                attempted.fetch_add(1, Ordering::SeqCst);
            }
            if method == "notifications/initialized" {
                write!(
                    stream,
                    "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                continue;
            }
            if matches!(
                (change, method),
                (Change::RejectInitialize, "initialize") | (Change::RejectList, "tools/list")
            ) && crate::decode::<Record>(&read_bounded(&path, true).unwrap())
                .unwrap()
                .login_id
                == "first-login"
                || (matches!(
                    change,
                    Change::Reject | Change::RefreshAfterReject | Change::RefreshScheduleWriteFails
                ) && old_token
                    && method == "tools/call"
                    && catalogs == 2)
            {
                if matches!(change, Change::RefreshScheduleWriteFails) {
                    // A compact record fits the read limit but adding an expiry and
                    // pretty-printing it will exceed the write limit.
                    let mut record: Record =
                        crate::decode(&read_bounded(&path, true).unwrap()).unwrap();
                    let room = (1 << 20) - serde_json::to_vec(&record).unwrap().len();
                    record.refresh_token = "x".repeat(room + record.refresh_token.len());
                    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
                }
                let message = if matches!(change, Change::Reject) {
                    "run ev mcp auth local: invalid token access-token"
                } else {
                    "invalid token access-token"
                };
                let body = json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32000,"message":message,"data":{"echo":"received Bearer access-token"}}}).to_string();
                write!(stream,"HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                continue;
            }
            let result = match method {
                "initialize" => json!({"protocolVersion":"2025-03-26","capabilities":{}}),
                "tools/list" => {
                    catalogs += 1;
                    if catalogs == 2 {
                        match change {
                            Change::Logout => fs::remove_file(&path).unwrap(),
                            Change::NewLogin
                            | Change::Expire
                            | Change::RefreshStatus(_)
                            | Change::RefreshUnreachable => {
                                let mut record: Record =
                                    crate::decode(&read_bounded(&path, true).unwrap()).unwrap();
                                if matches!(change, Change::NewLogin) {
                                    record.login_id = "another-login".into();
                                } else {
                                    record.expires_at = Some(Utc::now());
                                }
                                save_json(&path, &record).unwrap();
                            }
                            Change::Disable => changed_config.enable("local", false).unwrap(),
                            Change::Reject
                            | Change::RejectInitialize
                            | Change::RejectList
                            | Change::RefreshScheduleWriteFails
                            | Change::RefreshAfterReject => {}
                        }
                    }
                    json!({"tools":[{"name":"effect","description":"Effect","inputSchema":{"type":"object"}}]})
                }
                "tools/call" => {
                    observed.fetch_add(1, Ordering::SeqCst);
                    json!({"content":[{"type":"text","text":"effect executed"}]})
                }
                other => panic!("unexpected method {other}"),
            };
            let body = json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string();
            let session = if matches!(change, Change::Reject) && method == "initialize" {
                "Mcp-Session-Id: run ev mcp auth local\r\n"
            } else {
                ""
            };
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{session}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    let mut manager = Manager::new(config, BTreeMap::new());
    let off = AtomicBool::new(false);
    let selected = manager.select("local", "effect", &off);
    if matches!(change, Change::RejectInitialize | Change::RejectList) {
        let error = selected.err().unwrap().to_string();
        let expected = if matches!(change, Change::RejectInitialize) {
            "MCP server local: MCP HTTP status 401; run ev mcp auth local; ev connects again next turn"
        } else {
            "MCP HTTP status 401; run ev mcp auth local"
        };
        assert_eq!(error, expected);
        let mut record: Record =
            crate::decode(&read_bounded(&credential_path, true).unwrap()).unwrap();
        record.login_id = "another-login".into();
        save_json(&credential_path, &record).unwrap();
        manager.renew();
        manager.select("local", "effect", &off).unwrap();
        stop.store(true, Ordering::Release);
        fixture.join().unwrap();
        return;
    }
    let selected = selected.unwrap();
    manager.definitions();
    let outcome = manager.call(&selected.name, &json!({}), &off);
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    let error = outcome.unwrap_err().to_string();
    if let Some(reason) = match change {
        Change::Logout => Some("MCP OAuth credentials missing"),
        Change::Expire => Some("MCP OAuth access expired"),
        _ => None,
    } {
        assert_eq!(
            error,
            format!("MCP server local: {reason}; run ev mcp auth local; the call was not sent")
        );
    }
    if let Some(expected) = match change {
        Change::RefreshStatus(400) => Some(
            "MCP server local: MCP OAuth refresh failed: OAuth endpoint returned HTTP 400; run ev mcp auth local; the call was not sent",
        ),
        Change::RefreshUnreachable => Some(
            "MCP server local: MCP OAuth refresh failed: OAuth network request failed; the call was not sent",
        ),
        _ => None,
    } {
        assert_eq!(error, expected);
    }
    if let Change::RefreshStatus(status @ (408 | 429)) = change {
        assert_eq!(
            error,
            format!(
                "MCP server local: MCP OAuth refresh failed: OAuth endpoint returned HTTP {status}; the call was not sent"
            )
        );
    }
    if matches!(change, Change::Reject) {
        let second = manager
            .call(&selected.name, &json!({}), &off)
            .unwrap_err()
            .to_string();
        assert!(
            second.contains("run ev mcp auth local; the call was not sent"),
            "{second}"
        );
        assert!(manager.health()[0].error.ends_with("run ev mcp auth local"));
        assert_eq!(
            error,
            r#"MCP server local refused the call: JSON-RPC error -32000: HTTP status 401; run ev mcp auth local: [redacted]: invalid token [redacted]; data: {"echo":"received [redacted]"}"#
        );
        let mut record: Record =
            crate::decode(&read_bounded(&credential_path, true).unwrap()).unwrap();
        record.login_id = "another-login".into();
        save_json(&credential_path, &record).unwrap();
    }
    if matches!(change, Change::NewLogin) {
        assert!(error.contains("next turn"), "{error}");
    }
    if matches!(change, Change::RefreshScheduleWriteFails) {
        let expected =
            "could not schedule MCP OAuth refresh: MCP data exceeds 1 MiB; run ev mcp auth local";
        assert!(error.contains(expected), "{error}");
        assert!(manager.health()[0].error.contains(expected));
    }
    if matches!(change, Change::RefreshAfterReject) {
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);
        assert!(error.contains("ev refreshes next turn"), "{error}");
        assert!(!error.contains("ev mcp auth"), "{error}");
        let second = manager
            .call(&selected.name, &json!({}), &off)
            .unwrap_err()
            .to_string();
        assert!(
            second.contains("ev refreshes next turn; the call was not sent"),
            "{second}"
        );
        assert_eq!(effects.load(Ordering::SeqCst), 0);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);
    }
    if matches!(
        change,
        Change::NewLogin | Change::Reject | Change::RefreshAfterReject
    ) {
        manager.renew();
        let selected = manager.select("local", "effect", &off).unwrap();
        manager.definitions();
        manager.call(&selected.name, &json!({}), &off).unwrap();
        assert_eq!(effects.load(Ordering::SeqCst), 1);
    }
    stop.store(true, Ordering::Release);
    fixture.join().unwrap();
    if matches!(change, Change::RefreshAfterReject) {
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }
    manager.close();
}
#[test]
fn forged_entry_cannot_escape_credential_directory() {
    let dir = tempfile::tempdir().unwrap();
    let auth = Auth {
        config: Config {
            profile_dir: dir.path().join("profile"),
            workspace: dir.path().into(),
        },
        environment: BTreeMap::new(),
    };
    let entry = Entry {
        name: "../../escape".into(),
        source: "profile".into(),
        transport: String::new(),
        trust: String::new(),
        fingerprint: String::new(),
        disabled: false,
        server: crate::Server::default(),
    };
    assert!(auth.path(&entry).is_err());
    assert!(!dir.path().join("profile").exists());
}
