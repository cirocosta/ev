use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

struct Fixture {
    client: ev_client::Client,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Fixture {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "fixture",
        );
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let log = requests.clone();
        let done = stop.clone();
        let worker = std::thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let Some(request) = read_request(&mut stream) else {
                    continue;
                };
                let first = request.lines().next().unwrap().to_string();
                log.lock().unwrap().push(request);
                let body = if first.contains("/v1/info ") {
                    r#"{"api":9,"name":"fixture"}"#.to_string()
                } else if first.contains("/v1/machines ") {
                    "[]".to_string()
                } else {
                    snapshot_json()
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self {
            client,
            requests,
            stop,
            worker: Some(worker),
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.worker.take().unwrap().join();
    }
}
fn read_request(stream: &mut std::net::TcpStream) -> Option<String> {
    let mut reader = BufReader::new(stream);
    let mut request = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        request.push_str(&line);
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    request.push_str(&String::from_utf8(body).ok()?);
    Some(request)
}
fn snapshot_json() -> String {
    serde_json::json!({"revision":"1", "can_manage":true,"can_set_defaults":true,
        "config":{"connections":[{"id":"router","name":"Router","adapter":"router"}]},
        "adapters":[{"id":"chat","name":"Chat"}]})
    .to_string()
}
fn seed(p: &mut Providers, cx: &mut Context<Providers>) {
    p.machines = vec![server("local", true)];
    p.connection = Some(0);
    p.accept(serde_json::from_str(&snapshot_json()).unwrap(), cx);
}
fn click(cx: &mut ev_gui::VisualTestContext, selector: &'static str) {
    cx.update(|w, cx| w.draw(cx).clear());
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"));
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
}
#[ev_gui::test]
fn standalone_discovers_local_and_saves(cx: &mut ev_gui::TestAppContext) {
    let fixture = Fixture::new();
    let local = fixture.client.clone();
    let (settings, cx) =
        cx.add_window_view(move |w, cx| Settings::standalone(w, cx, move || local));
    cx.run_until_parked();
    settings.update(cx, |s, cx| {
        s.providers.update(cx, |p, cx| {
            assert!(
                p.snapshot.is_some(),
                "standalone must load provider settings without a Root"
            );
            assert!(p.machines[0].local);
            p.show_defaults(true, cx);
            p.fields[0].update(cx, |e, cx| e.set_text("edited", cx));
            p.save(cx);
        });
    });
    cx.run_until_parked();
    assert!(
        fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.starts_with("PUT /v1/providers/settings ") && r.contains("edited"))
    );
}
#[ev_gui::test]
fn header_tab_enters_providers_and_defaults(cx: &mut ev_gui::TestAppContext) {
    let fixture = Fixture::new();
    let (settings, cx) = cx.add_window_view(Settings::embedded);
    cx.run_until_parked();
    for tab in [Tab::Providers, Tab::Defaults] {
        cx.update(|w, cx| {
            settings.update(cx, |s, cx| {
                s.providers.update(cx, |p, cx| {
                    seed(p, cx);
                    p.machines[0].client = fixture.client.clone();
                });
                s.switch_tab(tab, w, cx);
                w.focus(&s.controls[4]);
            });
        });
        cx.update(|w, cx| w.draw(cx).clear());
        cx.simulate_keystrokes("tab");
        cx.update(|w, cx| {
            settings.update(cx, |s, _| {
                assert!(
                    !s.controls.iter().any(|h| h.is_focused(w)),
                    "Tab must leave header"
                );
            });
        });
        cx.simulate_keystrokes("shift-tab");
        cx.update(|w, cx| settings.update(cx, |s, _| assert!(s.controls[4].is_focused(w))));
        cx.simulate_keystrokes("tab tab");
        if tab == Tab::Providers {
            cx.simulate_keystrokes("tab");
        }
        cx.simulate_keystrokes("x");
        settings.update(cx, |s, cx| {
            s.providers.update(cx, |p, cx| {
                assert!(
                    p.fields[0].read(cx).text().contains('x'),
                    "keyboard must reach editable field"
                );
            });
        });
        let before = fixture.requests.lock().unwrap().len();
        for _ in 0..100 {
            if cx.update(|w, cx| settings.read(cx).controls[0].is_focused(w)) {
                break;
            }
            cx.simulate_keystrokes("shift-tab");
        }
        cx.update(|w, cx| assert!(settings.read(cx).controls[0].is_focused(w)));
        // reverse traversal wraps from the first header to Reload, Discard, then Save.
        cx.simulate_keystrokes("shift-tab shift-tab shift-tab");
        crate::cards::press(cx, "enter");
        cx.run_until_parked();
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), before + 1, "keyboard must activate Save");
        assert!(
            requests
                .last()
                .unwrap()
                .starts_with("PUT /v1/providers/settings ")
        );
        drop(requests);
    }
}
#[ev_gui::test]
fn pending_key_blocks_add_and_nonkey_auth(cx: &mut ev_gui::TestAppContext) {
    let fixture = Fixture::new();
    let (panel, cx) = cx.add_window_view(|_, cx| Providers::new(cx));
    panel.update(cx, |p, cx| {
        seed(p, cx);
        p.machines[0].client = fixture.client.clone();
        p.key.update(cx, |e, cx| e.set_text("router-secret", cx));
    });
    click(cx, "provider-control-Add Chat");
    panel.update(cx, |p, cx| {
        assert_eq!(p.connection, Some(0), "Add must not retarget a pending key");
        assert_eq!(p.draft.connections.len(), 1);
        assert_eq!(p.key.read(cx).text(), "router-secret");
    });
    for selector in [
        "provider-control-Automatic",
        "provider-control-Log out",
        "provider-control-Remove connection",
    ] {
        click(cx, selector);
        panel.update(cx, |p, cx| {
            assert!(!p.busy);
            assert_eq!(p.key.read(cx).text(), "router-secret");
            assert_eq!(p.connection, Some(0));
        });
    }
    cx.run_until_parked();
    assert!(
        fixture.requests.lock().unwrap().is_empty(),
        "no authentication call may consume a pending key implicitly"
    );
    click(cx, "provider-control-Discard edits");
    click(cx, "provider-control-Add Chat");
    panel.update(cx, |p, cx| {
        assert_eq!(p.connection, Some(1));
        assert_eq!(p.key.read(cx).text(), "");
    });
}
#[ev_gui::test]
fn pending_key_blocks_endpoint_and_id_save(cx: &mut ev_gui::TestAppContext) {
    let fixture = Fixture::new();
    let (panel, cx) = cx.add_window_view(|_, cx| Providers::new(cx));
    panel.update(cx, |p, cx| {
        seed(p, cx);
        p.machines[0].client = fixture.client.clone();
        p.key.update(cx, |e, cx| e.set_text("router-secret", cx));
    });
    for (index, value) in [(1, "https://different.example"), (3, "different-id")] {
        panel.update(cx, |p, cx| {
            p.discard(cx);
            p.key.update(cx, |e, cx| e.set_text("router-secret", cx));
            p.fields[index].update(cx, |e, cx| e.set_text(value, cx));
        });
        click(cx, "provider-control-Save");
        panel.update(cx, |p, cx| {
            assert!(!p.busy, "Save must not rebind an unsent secret");
            assert_eq!(p.key.read(cx).text(), "router-secret");
        });
    }
    cx.run_until_parked();
    assert!(fixture.requests.lock().unwrap().is_empty());
}

#[ev_gui::test]
fn defaults_fit_work_and_background_and_native_adapters_have_effort(
    cx: &mut ev_gui::TestAppContext,
) {
    let (panel, cx) = cx.add_window_view(|_, cx| Providers::new(cx));
    cx.simulate_resize(ev_gui::size(px(1000.), px(840.)));
    panel.update(cx, |p, cx| {
        let mut snapshot = api::Snapshot {
            can_set_defaults: true,
            ..Default::default()
        };
        for adapter in ["codex", "claude", "router", "openrouter", "chat"] {
            snapshot.providers.push(api::ProviderInfo {
                id: adapter.into(),
                name: adapter.into(),
                adapter: adapter.into(),
                capabilities: vec!["session".into(), "text".into()],
                models: vec!["model-one".into(), "model-two".into(), "model-three".into()],
                ..Default::default()
            });
        }
        snapshot.config.defaults.work.connection = "codex".into();
        snapshot.config.defaults.background.connection = "chat".into();
        p.accept(snapshot, cx);
        p.show_defaults(true, cx);
    });
    cx.update(|w, cx| w.draw(cx).clear());
    for selector in [
        "role-heading-0",
        "role-heading-1",
        "role-1-budget",
        "role-0-connection-codex",
        "role-1-connection-chat",
        "role-0-effort",
    ] {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        assert!(
            bounds.top() >= px(0.) && bounds.bottom() <= px(840.),
            "{selector}: {bounds:?}"
        );
        assert!(
            bounds.left() >= px(36.) && bounds.right() <= px(964.),
            "{selector} exceeds the settings column: {bounds:?}"
        );
    }
    assert!(cx.debug_bounds("role-0-effort").unwrap().size.height > px(0.));
    cx.simulate_resize(ev_gui::size(px(1800.), px(840.)));
    cx.update(|w, cx| w.draw(cx).clear());
    let budget = cx.debug_bounds("role-1-budget").unwrap();
    assert!(budget.right() <= px(1364.), "wide defaults: {budget:?}");
    cx.simulate_resize(ev_gui::size(px(1000.), px(840.)));
    cx.update(|w, cx| w.draw(cx).clear());
    click(cx, "role-0-connection-claude");
    panel.update(cx, |p, cx| {
        p.sync(cx);
        assert_eq!(p.draft.defaults.work.effort, "low");
    });
    cx.update(|w, cx| w.draw(cx).clear());
    assert!(cx.debug_bounds("role-0-effort").unwrap().size.height > px(0.));
    for selector in [
        "role-0-connection-router",
        "role-0-connection-openrouter",
        "role-0-connection-chat",
    ] {
        click(cx, selector);
        cx.update(|w, cx| w.draw(cx).clear());
        // the empty effort slot overwrites stale debug bounds after switching transport.
        assert_eq!(
            cx.debug_bounds("role-0-effort").unwrap().size.height,
            px(0.)
        );
    }
    panel.update(cx, |p, cx| {
        assert_eq!(p.draft.defaults.work.connection, "chat");
        assert_eq!(p.fields[1].read(cx).text(), "");
    });
}
