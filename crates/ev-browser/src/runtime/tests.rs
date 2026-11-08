use super::*;
use std::sync::{Arc, Mutex, atomic::Ordering};
fn running(off: &AtomicBool) -> Halt<'_> {
    Halt {
        cancel: off,
        closed: off,
    }
}
fn pipes() -> (Cdp, Cdp) {
    let (a, b) = channel().unwrap();
    let (c, d) = channel().unwrap();
    (
        Cdp::new(a, File::from(d)).unwrap(),
        Cdp::new(c, File::from(b)).unwrap(),
    )
}
fn runtime(cdp: Cdp) -> Runtime {
    let profile = tempfile::tempdir().unwrap();
    let lock = File::create(profile.path().join(".ev-owner")).unwrap();
    let mut command = Command::new("/bin/sleep");
    command
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    Runtime {
        child: command.spawn().unwrap(),
        profile,
        profile_lock: lock,
        cdp: Some(cdp),
        diagnostics: None,
        cleanup: CleanupState::Active,
        deadline: Instant::now() + Duration::from_secs(45),
        next: 0,
        tabs: vec![Tab {
            id: "tab1".into(),
            target: "t1".into(),
            title: String::new(),
            session: "s1".into(),
            url: "http://localhost/one".into(),
            refs: BTreeMap::new(),
            console: VecDeque::new(),
            errors: VecDeque::new(),
            epoch: 0,
            frame: String::new(),
            loader: String::new(),
            loaded: BTreeSet::new(),
            loading: false,
            within: 0,
        }],
        active: 0,
        next_tab: 1,
        guarded: BTreeMap::new(),
        closing: BTreeSet::new(),
        width: 1280,
        height: 720,
    }
}
fn respond(peer: &mut Cdp, result: &Value) -> Value {
    let off = AtomicBool::new(false);
    let deadline = Instant::now() + Duration::from_secs(2);
    let request: Value =
        serde_json::from_slice(&peer.read(deadline, running(&off)).unwrap()).unwrap();
    peer.send(
        &json!({"id":request["id"],"result":result}).to_string(),
        deadline,
        running(&off),
    )
    .unwrap();
    request
}
#[test]
fn malformed_debugger_frame_preserves_the_next_buffered_reply() {
    for malformed in [b"".as_slice(), b"{".as_slice(), b"\xff".as_slice()] {
        let (parent, mut peer) = pipes();
        let malformed = malformed.to_vec();
        let fixture = thread::spawn(move || {
            let off = AtomicBool::new(false);
            let until = Instant::now() + Duration::from_secs(2);
            let first =
                serde_json::from_slice::<Value>(&peer.read(until, running(&off)).unwrap()).unwrap();
            assert_eq!(first["id"], 1);
            assert_eq!(first["method"], "Test.invalid");
            // runtime(parent) starts next=0. emit both frames before another
            // request can cause a reply, so framing must preserve buffered bytes.
            let mut replies = malformed;
            replies.push(0);
            replies.extend(
                serde_json::to_vec(&json!({"id":2,"result":{"marker":"next-frame"}})).unwrap(),
            );
            replies.push(0);
            peer.output.write_all(&replies).unwrap();
            // keep the writer alive and validate the second request; do not reply.
            let second =
                serde_json::from_slice::<Value>(&peer.read(until, running(&off)).unwrap()).unwrap();
            assert_eq!(second["id"], 2);
            assert_eq!(second["method"], "Test.after");
        });
        let mut runtime = runtime(parent);
        let off = AtomicBool::new(false);
        let error = runtime
            .call(None, "Test.invalid", json!({}), running(&off))
            .unwrap_err();
        assert_eq!(error.kind, crate::FailureKind::Transport);
        assert_eq!(error.outcome, crate::ActionOutcome::Unknown);
        assert_eq!(error.message, "invalid Chrome debugger response");
        // this private fixture characterizes framing only; public owners may close
        // a runtime after a transport failure and must retain that policy.
        assert_eq!(
            runtime
                .call(None, "Test.after", json!({}), running(&off))
                .unwrap()["marker"],
            "next-frame"
        );
        fixture.join().unwrap();
    }
}
#[test]
fn opaque_snapshot_references_stay_stable_and_are_invalid_after_navigation() {
    let (parent, mut peer) = pipes();
    let fixture = thread::spawn(move || {
        let tree = json!({"nodes":[{"role":{"value":"button"},"name":{"value":"Run"},"backendDOMNodeId":7}]});
        assert_eq!(
            respond(&mut peer, &tree)["method"],
            "Accessibility.getFullAXTree"
        );
        respond(&mut peer, &tree);
        respond(&mut peer, &tree);
    });
    let mut runtime = runtime(parent);
    let off = AtomicBool::new(false);
    let mut next = 0;
    assert!(
        runtime
            .snapshot("", true, &mut next, running(&off))
            .unwrap()
            .contains("ref=e1")
    );
    assert!(
        runtime
            .snapshot("", true, &mut next, running(&off))
            .unwrap()
            .contains("ref=e1")
    );
    runtime.event(&json!({"sessionId":"s1","method":"Page.frameNavigated","params":{"frame":{"url":"http://localhost/two"}}})).unwrap();
    assert!(runtime.backend("@e1", running(&off)).is_err());
    assert!(
        runtime
            .snapshot("", true, &mut next, running(&off))
            .unwrap()
            .contains("ref=e2")
    );
    fixture.join().unwrap();
}
#[test]
fn popup_is_resumed_and_dialog_is_dismissed_before_main_reply() {
    let (parent, mut peer) = pipes();
    let fixture = thread::spawn(move || {
        let off = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(2);
        let request: Value =
            serde_json::from_slice(&peer.read(deadline, running(&off)).unwrap()).unwrap();
        peer.send(&json!({"method":"Target.attachedToTarget","params":{"sessionId":"popup","targetInfo":{"targetId":"t2"},"waitingForDebugger":true}}).to_string(),deadline,running(&off)).unwrap();
        let enable: Value =
            serde_json::from_slice(&peer.read(deadline, running(&off)).unwrap()).unwrap();
        assert_eq!(enable["method"], "Page.enable");
        let resume: Value =
            serde_json::from_slice(&peer.read(deadline, running(&off)).unwrap()).unwrap();
        assert_eq!(resume["method"], "Runtime.runIfWaitingForDebugger");
        peer.send(&json!({"sessionId":"popup","method":"Page.javascriptDialogOpening","params":{"type":"alert"}}).to_string(),deadline,running(&off)).unwrap();
        let dismiss: Value =
            serde_json::from_slice(&peer.read(deadline, running(&off)).unwrap()).unwrap();
        assert_eq!(dismiss["method"], "Page.handleJavaScriptDialog");
        assert_eq!(dismiss["params"]["accept"], false);
        peer.send(
            &json!({"id":request["id"],"result":{}}).to_string(),
            deadline,
            running(&off),
        )
        .unwrap();
    });
    let mut runtime = runtime(parent);
    let off = AtomicBool::new(false);
    runtime
        .call(None, "Target.getTargets", json!({}), running(&off))
        .unwrap();
    assert_eq!(runtime.guarded["t2"], "popup");
    fixture.join().unwrap();
}
#[test]
fn cancellation_interrupts_a_pending_pipe_read() {
    let (parent, _peer) = pipes();
    let mut runtime = runtime(parent);
    let cancel = Arc::new(AtomicBool::new(false));
    let update = cancel.clone();
    let thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(30));
        update.store(true, Ordering::Release);
    });
    let started = Instant::now();
    assert!(
        runtime
            .call(
                None,
                "Target.getTargets",
                json!({}),
                Halt {
                    cancel: &cancel,
                    closed: &AtomicBool::new(false),
                },
            )
            .unwrap_err()
            .is_transport()
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    thread.join().unwrap();
}
#[test]
fn oversized_frames_are_bounded_and_drained_before_next_reply() {
    let (mut parent, mut peer) = pipes();
    let fixture = thread::spawn(move || {
        let off = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        peer.send(&"x".repeat((16 << 20) + 1), deadline, running(&off))
            .unwrap();
        peer.send("{}", deadline, running(&off)).unwrap();
    });
    let off = AtomicBool::new(false);
    let deadline = Instant::now() + Duration::from_secs(5);
    assert!(
        !parent
            .read(deadline, running(&off))
            .unwrap_err()
            .is_transport()
    );
    assert_eq!(parent.read(deadline, running(&off)).unwrap(), b"{}");
    fixture.join().unwrap();
}
#[test]
fn navigation_waits_for_the_acknowledged_loader_not_old_page_readiness() {
    let (parent, mut peer) = pipes();
    let fixture = thread::spawn(move || {
        let off = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(2);
        let navigation: Value =
            serde_json::from_slice(&peer.read(deadline, running(&off)).unwrap()).unwrap();
        assert_eq!(navigation["method"], "Page.navigate");
        peer.send(
            &json!({"id":navigation["id"],"result":{"loaderId":"new-loader"}}).to_string(),
            deadline,
            running(&off),
        )
        .unwrap();
        // the previous page can remain complete until the new navigation commits.
        respond(&mut peer, &json!({"result":{"value":0}}));
        let poll: Value =
            serde_json::from_slice(&peer.read(deadline, running(&off)).unwrap()).unwrap();
        peer.send(&json!({"sessionId":"s1","method":"Page.frameNavigated","params":{"frame":{"id":"main","loaderId":"new-loader","url":"http://localhost/two"}}}).to_string(),deadline,running(&off)).unwrap();
        peer.send(&json!({"sessionId":"s1","method":"Page.lifecycleEvent","params":{"frameId":"main","loaderId":"new-loader","name":"DOMContentLoaded"}}).to_string(),deadline,running(&off)).unwrap();
        peer.send(
            &json!({"id":poll["id"],"result":{"result":{"value":0}}}).to_string(),
            deadline,
            running(&off),
        )
        .unwrap();
    });
    let mut runtime = runtime(parent);
    let off = AtomicBool::new(false);
    runtime
        .navigate("http://localhost/two", running(&off))
        .unwrap();
    assert_eq!(runtime.tabs[0].url, "http://localhost/two");
    assert!(runtime.tabs[0].loaded.contains("new-loader"));
    fixture.join().unwrap();
}
#[test]
fn local_predicate_timeout_keeps_partial_framing_and_late_replies_safe() {
    let (parent, mut peer) = pipes();
    let fixture = thread::spawn(move || {
        let off = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(2);
        let predicate: Value =
            serde_json::from_slice(&peer.read(deadline, running(&off)).unwrap()).unwrap();
        assert_eq!(predicate["params"]["throwOnSideEffect"], true);
        let response = json!({"id":predicate["id"],"result":{"result":{"value":true}}}).to_string();
        let split = response.len() / 2;
        peer.output
            .write_all(&response.as_bytes()[..split])
            .unwrap();
        thread::sleep(Duration::from_millis(80));
        peer.output
            .write_all(&response.as_bytes()[split..])
            .unwrap();
        peer.output.write_all(&[0]).unwrap();
        respond(&mut peer, &json!({"marker":"after"}));
    });
    let mut runtime = runtime(parent);
    let off = AtomicBool::new(false);
    let request =
        Request::parse(&json!({"action":"wait","selector":"#absent","timeout_ms":30})).unwrap();
    let error = runtime.wait(&request, running(&off)).unwrap_err();
    assert!(
        !error.is_transport(),
        "a local read-only timeout must preserve the page: {error}"
    );
    assert_eq!(
        runtime
            .call(None, "Test.after", json!({}), running(&off))
            .unwrap()["marker"],
        "after"
    );
    fixture.join().unwrap();
}
#[test]
fn tab_setup_subscribes_to_lifecycle_and_rolls_back_before_retry() {
    let (parent, mut peer) = pipes();
    let fixture = thread::spawn(move || {
        let off = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(2);
        assert_eq!(
            respond(&mut peer, &json!({"sessionId":"partial"}))["method"],
            "Target.attachToTarget"
        );
        let enable: Value =
            serde_json::from_slice(&peer.read(deadline, running(&off)).unwrap()).unwrap();
        peer.send(
            &json!({"id":enable["id"],"error":{"code":-32000,"message":"setup failed"}})
                .to_string(),
            deadline,
            running(&off),
        )
        .unwrap();
        assert_eq!(
            respond(&mut peer, &json!({}))["method"],
            "Target.detachFromTarget"
        );
        assert_eq!(
            respond(&mut peer, &json!({"sessionId":"ready"}))["method"],
            "Target.attachToTarget"
        );
        for method in [
            "Page.enable",
            "Runtime.enable",
            "DOM.enable",
            "Accessibility.enable",
            "Page.setLifecycleEventsEnabled",
            "Emulation.setDeviceMetricsOverride",
        ] {
            let request = respond(&mut peer, &json!({}));
            assert_eq!(request["method"], method);
            if method == "Page.setLifecycleEventsEnabled" {
                assert_eq!(request["params"]["enabled"], true);
            }
        }
        assert_eq!(
            respond(
                &mut peer,
                &json!({"frameTree":{"frame":{"id":"main","loaderId":"initial","url":"http://localhost/ready"}}})
            )["method"],
            "Page.getFrameTree"
        );
    });
    let mut runtime = runtime(parent);
    runtime.tabs[0].session.clear();
    let off = AtomicBool::new(false);
    assert!(runtime.attach(0, running(&off)).is_err());
    assert_eq!(runtime.tabs[0].session, "");
    runtime.attach(0, running(&off)).unwrap();
    assert_eq!(runtime.tabs[0].session, "ready");
    assert_eq!(runtime.tabs[0].frame, "main");
    fixture.join().unwrap();
}
#[test]
fn snapshots_budget_only_printed_refs_and_never_reuse_exhausted_ids() {
    let (parent, _peer) = pipes();
    let mut runtime = runtime(parent);
    let tab = &mut runtime.tabs[0];
    let nodes = json!([{ "role":{"value":"button"},"name":{"value":"Small"},"backendDOMNodeId":1 },{ "role":{"value":"button"},"name":{"value":"界".repeat(32<<10)},"backendDOMNodeId":2 }]);
    let mut next = 0;
    let text = render_snapshot(tab, nodes.as_array().unwrap(), false, &mut next).unwrap();
    assert_eq!(next, 1);
    assert_eq!(tab.refs.len(), 1);
    assert!(text.len() <= 32 << 10);
    tab.url = "界".repeat(32 << 10);
    let text = render_snapshot(tab, &[], false, &mut next).unwrap();
    assert!(text.len() <= 32 << 10);
    tab.url.clear();
    tab.refs.clear();
    next = u64::MAX;
    assert!(render_snapshot(tab, &nodes.as_array().unwrap()[..1], false, &mut next).is_err());
    assert_eq!(next, u64::MAX);
    assert_eq!(tab.refs.len(), 0);
}
#[test]
fn png_screenshots_validate_dimensions_before_blob_admission() {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 2, 3);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0; 18]).unwrap();
    }
    validate_png(&bytes, 2, 3).unwrap();
    assert!(validate_png(&bytes, 0, 3).is_err());
    assert!(validate_png(&bytes, 1, 0).is_err());
    assert!(validate_png(b"\x89PNG\r\n\x1a\n", 1280, 720).is_err());
}
#[test]
fn chrome_launch_uses_private_cwd_environment_and_key_storage_and_reaps_failure() {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("chrome-fixture");
    let args = dir.path().join("args");
    let cwd = dir.path().join("cwd");
    let env = dir.path().join("environment");
    let pid = dir.path().join("pid");
    fs::write(&executable,format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\npwd > '{}'\nprintf '%s' \"$SESSION_MARKER\" > '{}'\nprintf '%s' \"$$\" > '{}'\nprintf 'startup fixture error' >&2\nexit 7\n",args.display(),cwd.display(),env.display(),pid.display())).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let config = Config {
        directory: dir.path().into(),
        environment: BTreeMap::from([
            (
                "EV_BROWSER_CHROME".into(),
                executable.to_string_lossy().into_owned(),
            ),
            ("SESSION_MARKER".into(), "captured".into()),
        ]),
    };
    let off = AtomicBool::new(false);
    let Err(failure) = Runtime::start(&config, running(&off)) else {
        panic!("fixture must fail");
    };
    let error = failure.error;
    assert!(error.message.contains("startup fixture error"));
    assert_eq!(fs::read_to_string(env).unwrap(), "captured");
    assert_eq!(
        fs::read_to_string(cwd).unwrap().trim(),
        dir.path().canonicalize().unwrap().to_str().unwrap()
    );
    let args = fs::read_to_string(args).unwrap();
    assert!(args.lines().any(|arg| arg == "--remote-debugging-pipe"));
    assert!(args.lines().any(|arg| arg == "--mute-audio"));
    assert!(!args.contains("--no-sandbox"));
    #[cfg(target_os = "macos")]
    assert!(args.lines().any(|arg| arg == "--use-mock-keychain"));
    #[cfg(target_os = "linux")]
    assert!(args.lines().any(|arg| arg == "--password-store=basic"));
    let profile = args
        .lines()
        .find_map(|arg| arg.strip_prefix("--user-data-dir="))
        .unwrap();
    assert!(!std::path::Path::new(profile).exists());
    let pid = fs::read_to_string(pid).unwrap().parse::<i32>().unwrap();
    assert!(nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_err());
}
#[test]
fn failed_startup_preserves_cleanup_owner_for_explicit_retry() {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("chrome-fixture");
    let record = dir.path().join("profile-path");
    fs::write(
        &executable,
        format!(
            r#"#!/bin/sh
for arg in "$@"; do
    case "$arg" in --user-data-dir=*) profile=${{arg#--user-data-dir=}} ;; esac
done
case "$profile" in */ev-chrome-*) /bin/rm -rf -- "$profile" ;; *) exit 9 ;; esac
printf '%s' "$profile" > '{}'
printf 'blocked cleanup' > "$profile"
printf 'startup fixture failure' >&2
exit 7
"#,
            record.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let browser = crate::Browser::new(Config {
        directory: dir.path().into(),
        environment: BTreeMap::from([(
            "EV_BROWSER_CHROME".into(),
            executable.to_string_lossy().into_owned(),
        )]),
    });
    let off = AtomicBool::new(false);
    let request = Request::parse(&json!({"action":"open","url":"http://localhost"})).unwrap();
    let error = browser.execute(request, &off).unwrap_err();
    assert_eq!(error.kind, crate::FailureKind::Cleanup);
    assert!(browser.owner.lock().unwrap().runtime.is_some());
    let profile = PathBuf::from(fs::read_to_string(record).unwrap());
    assert!(profile.is_file());
    fs::remove_file(profile).unwrap();
    browser
        .execute(Request::parse(&json!({"action":"close"})).unwrap(), &off)
        .unwrap();
    assert!(browser.owner.lock().unwrap().runtime.is_none());
    browser.try_close().unwrap();
}
#[test]
fn failed_profile_cleanup_blocks_new_generation_and_explicit_close_can_retry() {
    let (parent, _peer) = pipes();
    let runtime = runtime(parent);
    let profile = runtime.profile.path().to_path_buf();
    fs::remove_dir_all(&profile).unwrap();
    fs::write(&profile, b"replacement file").unwrap();
    let browser = crate::Browser {
        config: Config {
            directory: std::env::temp_dir(),
            environment: BTreeMap::from([("EV_BROWSER_CHROME".into(), "/not-a-browser".into())]),
        },
        owner: Mutex::new(crate::Owner {
            runtime: Some(runtime),
            next_ref: 0,
            cleanup_problem: None,
        }),
        closed: AtomicBool::new(false),
    };
    let off = AtomicBool::new(false);
    let close = Request::parse(&json!({"action":"close"})).unwrap();
    assert_eq!(
        browser.execute(close.clone(), &off).unwrap_err().kind,
        crate::FailureKind::Cleanup
    );
    let open = Request::parse(&json!({"action":"open","url":"http://localhost"})).unwrap();
    let error = browser.execute(open, &off).unwrap_err();
    assert_eq!(error.kind, crate::FailureKind::Cleanup);
    assert!(error.message.contains("remove Chrome profile"));
    fs::remove_file(&profile).unwrap();
    browser.execute(close, &off).unwrap();
    assert!(browser.owner.lock().unwrap().runtime.is_none());
    browser.try_close().unwrap();
}
#[test]
fn uncertain_group_signal_is_accepted_only_after_reaping_and_absence_probe() {
    use nix::errno::Errno;
    assert_eq!(
        group_stop_error(Err(Errno::EPERM), || Err(Errno::ESRCH)),
        Ok(())
    );
    assert_eq!(
        group_stop_error(Err(Errno::EPERM), || Ok(())),
        Err(Errno::EPERM)
    );
    assert_eq!(
        group_stop_error(Err(Errno::EPERM), || Err(Errno::EPERM)),
        Err(Errno::EPERM)
    );
    assert_eq!(
        group_stop_error(Err(Errno::EINVAL), || Err(Errno::ESRCH)),
        Err(Errno::EINVAL)
    );
    group_stop_error(Err(Errno::ESRCH), || panic!("absent group needs no probe")).unwrap();
}
#[test]
fn acknowledged_closed_targets_are_not_rediscovered_while_chrome_still_lists_them() {
    let (parent, mut peer) = pipes();
    let targets = json!({"targetInfos":[{"type":"page","targetId":"t1","title":"One","url":"http://localhost/one"},{"type":"page","targetId":"t2","title":"Two","url":"http://localhost/two"}]});
    let fixture = thread::spawn(move || {
        assert_eq!(respond(&mut peer, &targets)["method"], "Target.getTargets");
        assert_eq!(respond(&mut peer, &targets)["method"], "Target.getTargets");
        assert_eq!(
            respond(&mut peer, &json!({"success":true}))["method"],
            "Target.closeTarget"
        );
        assert_eq!(respond(&mut peer, &targets)["method"], "Target.getTargets");
        assert_eq!(respond(&mut peer, &targets)["method"], "Target.getTargets");
    });
    let mut runtime = runtime(parent);
    let off = AtomicBool::new(false);
    runtime.sync_tabs(running(&off)).unwrap();
    assert_eq!(runtime.tabs.len(), 2);
    runtime
        .tab_action(
            &Request::parse(&json!({"action":"tab_close","tab":"tab2"})).unwrap(),
            running(&off),
        )
        .unwrap();
    runtime.sync_tabs(running(&off)).unwrap();
    assert_eq!(runtime.tabs.len(), 1);
    assert_eq!(runtime.tabs[0].id, "tab1");
    let error = runtime
        .tab_action(
            &Request::parse(&json!({"action":"tab_close","tab":"tab1"})).unwrap(),
            running(&off),
        )
        .unwrap_err();
    assert!(error.message.contains("cannot close the last tab"));
    fixture.join().unwrap();
}
#[test]
fn default_page_read_supports_documents_without_html_body() {
    let (parent, mut peer) = pipes();
    let fixture = thread::spawn(move || {
        let request = respond(&mut peer, &json!({"result":{"value":"SVG diagram text"}}));
        assert_eq!(request["method"], "Runtime.evaluate");
        assert!(
            request["params"]["expression"]
                .as_str()
                .unwrap()
                .contains("document.documentElement")
        );
    });
    let mut runtime = runtime(parent);
    let off = AtomicBool::new(false);
    assert_eq!(
        runtime.read_text("", running(&off)).unwrap(),
        "SVG diagram text"
    );
    fixture.join().unwrap();
}
#[test]
fn page_exceptions_are_distinct_from_transport_failures() {
    let error = js_value(
        json!({"exceptionDetails":{"text":"failed","exception":{"description":"bad node"}}}),
    )
    .unwrap_err();
    assert!(!error.is_transport());
    assert!(error.to_string().contains("bad node"));
}

mod navigation_tests {
    use super::*;
    #[test]
    fn url_wait_patterns_match_the_whole_address() {
        assert!(url_matches(
            "**/account/*",
            "https://example.test/account/é"
        ));
        assert!(url_matches(
            "https://example.test/a*bc",
            "https://example.test/axyzbc"
        ));
        assert!(!url_matches(
            "https://example.test/login",
            "https://example.test/login/extra"
        ));
        assert!(!url_matches("**/done", "https://example.test/done/extra"));
    }
}
#[test]
fn a_vanished_active_tab_is_an_error_for_element_actions() {
    let (parent, mut peer) = pipes();
    let fixture = thread::spawn(move || {
        let targets = json!({"targetInfos":[{"type":"page","targetId":"t2","title":"","url":""}]});
        assert_eq!(respond(&mut peer, &targets)["method"], "Target.getTargets");
        // any later request fails the action with a transport error instead.
    });
    let mut runtime = runtime(parent);
    let off = AtomicBool::new(false);
    runtime.sync_tabs(running(&off)).unwrap();
    fixture.join().unwrap();
    assert_eq!(runtime.active, runtime.tabs.len());
    for result in [
        runtime.click("#submit", running(&off)).map(drop),
        runtime
            .on_node("#a", "function(){}", vec![], running(&off))
            .map(drop),
        runtime.backend("@e1", running(&off)).map(drop),
    ] {
        let error = result.unwrap_err();
        assert!(error.message.contains("no tab is active"), "{error}");
    }
}
