use std::ops::ControlFlow;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use ev_client::{Client, ProjectCreate};
use gpui::{Context, Window};

use super::Root;

pub(super) struct Attempt {
    machine: String,
    target: String,
    client: Client,
    request: ProjectCreate,
    cancel: Arc<AtomicBool>,
    pub(super) running: bool,
}

impl Attempt {
    pub(super) fn notice(&self) -> String {
        format!(
            "{}; retained ID {}. Retry uses the original target and settings",
            self.target, self.request.id
        )
    }
}

impl Root {
    pub(super) fn start_project(
        &mut self,
        key: &str,
        machine: Option<&str>,
        cwd: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if key == super::listing::NO_PROJECT {
            self.open_empty_session(machine, window, cx);
            return;
        }
        let machine = machine.filter(|m| !m.is_empty());
        let Some(placement) = self
            .placements
            .projects
            .get(key)
            .filter(|p| p.choices.iter().any(|c| c.project.is_some()))
        else {
            // a project no server configures starts where it always did:
            // in the row's directory, or where Auto places it.
            if let Some(machine) = machine {
                self.new_session(machine.to_string(), cwd, window, cx);
            } else if let Some(choice) = self
                .placements
                .projects
                .get(key)
                .and_then(|p| p.auto())
                .cloned()
            {
                let cwd = choice.cwd.unwrap_or(cwd);
                self.new_session(choice.machine, cwd, window, cx);
            }
            return;
        };
        let choice = machine.map_or_else(
            || placement.auto(),
            |m| placement.choices.iter().find(|c| c.machine == m),
        );
        let Some(choice) = choice.filter(|c| c.usable()).cloned() else {
            self.notice = Some(
                "No eligible server; refresh catalog or upgrade server (no cwd fallback)".into(),
            );
            cx.notify();
            return;
        };
        let Some(target) = choice.project else {
            self.new_session(choice.machine, choice.cwd.unwrap_or(cwd), window, cx);
            return;
        };
        self.prepare_managed(choice.machine, Some(target), window, cx);
    }

    pub(super) fn prepare_managed(
        &mut self,
        machine: String,
        target: Option<ev_client::ConfiguredProject>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_preparing.is_some()
            || self.project_attempt.as_ref().is_some_and(|a| a.running)
        {
            self.notice = Some("A project session is still being prepared".into());
            cx.notify();
            return;
        }
        // a stopped attempt stays retryable under its ID; a new start is a
        // new attempt with a new ID, as `ev --project` is.
        if let Some(stopped) = self.project_attempt.take() {
            self.retained_projects.push(stopped);
        }
        let Some(client) = self.client(&machine) else {
            self.notice = Some(format!("{machine} is not reachable"));
            cx.notify();
            return;
        };
        // resolve defaults off the terminal owner and retain them before POST.
        let label = target.as_ref().map_or_else(
            || format!("Empty workspace on {machine}"),
            |target| format!("{}: {} on {}", target.alias, target.repository, machine),
        );
        self.notice = Some(format!("Preparing {label}"));
        self.project_preparing = Some(cx.spawn_in(window, async move |this, cx| {
            let pinned = client.clone();
            let request = cx
                .background_executor()
                .spawn(async move {
                    match target {
                        Some(target) => pinned.project_request(&target),
                        None => pinned.empty_request(),
                    }
                })
                .await;
            let _ = this.update_in(cx, |root, window, cx| {
                root.project_preparing = None;
                match request {
                    Ok(request) => {
                        root.project_attempt = Some(Attempt {
                            machine,
                            target: label,
                            client,
                            request,
                            cancel: Arc::new(AtomicBool::new(false)),
                            running: false,
                        });
                        root.retry_project(window, cx);
                    }
                    Err(e) => {
                        root.notice = Some(format!("Could not prepare project: {e}"));
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn request_new(
        &mut self,
        request: crate::session::RequestNew,
        cx: &mut Context<Self>,
    ) {
        // /new preserves the edited cwd; the server restores its recorded discovery bound.
        let Some(client) = self.client(&request.machine) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let created = cx
                .background_executor()
                .spawn(async move { client.create(&request.request) })
                .await;
            let _ = this.update(cx, |root, cx| {
                match created {
                    Ok(info) => root.open_new(
                        &crate::session::OpenSession {
                            machine: request.machine,
                            session: info.id,
                        },
                        cx,
                    ),
                    Err(e) => root.notice = Some(format!("Could not start a session: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Forgets a stopped attempt: the current one, or retained row
    /// `index`. Its server artifacts stay where they are.
    pub(super) fn discard_project(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        match index {
            Some(index) if index < self.retained_projects.len() => {
                self.retained_projects.remove(index);
            }
            None if self.project_attempt.as_ref().is_some_and(|a| !a.running) => {
                self.project_attempt = None;
            }
            _ => return,
        }
        self.notice = None;
        cx.notify();
    }

    pub(super) fn retain_project(&mut self, cx: &mut Context<Self>) {
        if self.project_attempt.as_ref().is_some_and(|a| !a.running) {
            self.retained_projects
                .push(self.project_attempt.take().unwrap());
            self.notice = Some("Attempt retained for this window only; server artifacts are not removed. Retry from its retained ID row".into());
            cx.notify();
        }
    }

    pub(super) fn resume_project(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_attempt.is_some() || self.project_preparing.is_some() {
            self.notice =
                Some("Stop and retain the current attempt before retrying another".into());
            cx.notify();
            return;
        }
        if index < self.retained_projects.len() {
            self.project_attempt = Some(self.retained_projects.remove(index));
            self.retry_project(window, cx);
        }
    }

    pub(super) fn cancel_project(&mut self, cx: &mut Context<Self>) {
        if let Some(a) = &self.project_attempt {
            a.cancel.store(true, Ordering::Relaxed);
            self.notice = Some(format!(
                "Cancelling {}; retain ID {} for retry",
                a.target, a.request.id
            ));
            cx.notify();
        }
    }

    pub(super) fn retry_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(a) = &mut self.project_attempt else {
            return;
        };
        if a.running {
            return;
        }
        a.running = true;
        a.cancel = Arc::new(AtomicBool::new(false));
        let (client, request, cancel) = (a.client.clone(), a.request.clone(), a.cancel.clone());
        let label = a.target.clone();
        self.notice = Some(format!("Provisioning {label}; ID {}", request.id));
        let (tx, rx) = async_channel::bounded(8);
        let progress_label = label.clone();
        let progress_id = request.id.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(message) = rx.recv().await {
                if this
                    .update(cx, |root, cx| {
                        if !root
                            .project_attempt
                            .as_ref()
                            .is_some_and(|a| a.running && a.request.id == progress_id)
                        {
                            return;
                        }
                        root.notice = Some(format!("{progress_label}: {message}"));
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    client.create_project(&request, |message| {
                        if cancel.load(Ordering::Relaxed) {
                            return ControlFlow::Break(());
                        }
                        if let Some(message) = message {
                            let _ = tx.try_send(message.to_string());
                        }
                        ControlFlow::Continue(())
                    })
                })
                .await;
            let _ = this.update_in(cx, |root, _, cx| {
                let Some(a) = &mut root.project_attempt else {
                    return;
                };
                a.running = false;
                match outcome {
                    Ok(info) => {
                        let (machine, client) = (a.machine.clone(), a.client.clone());
                        root.select(machine, info.id, client, cx);
                        root.notice = None;
                        root.project_attempt = None;
                    }
                    Err(e) => {
                        root.notice = Some(format!(
                            "{label}: {e}. Retry uses original ID {} and target",
                            a.request.id
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn cwd_server(
        project: bool,
        requests: usize,
    ) -> (
        Client,
        std::thread::JoinHandle<Vec<(String, serde_json::Value)>>,
    ) {
        use std::io::{BufRead, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let task = std::thread::spawn(move || {
            let count = requests;
            let mut requests = Vec::new();
            for _ in 0..count {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut path = String::new();
                reader.read_line(&mut path).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut bytes = vec![0; length];
                reader.read_exact(&mut bytes).unwrap();
                requests.push((
                    path,
                    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_default(),
                ));
                let info = r#"{"api":4,"machine":"host","capabilities":["projects","empty-workspaces"],"defaults":{"model":"first"}}"#;
                if project && requests.last().unwrap().0.starts_with("GET ") {
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{info}",
                        info.len()
                    )
                    .unwrap();
                } else {
                    socket
                        .write_all(b"HTTP/1.1 500 Error\r\nContent-Length: 0\r\n\r\n")
                        .unwrap();
                }
            }
            requests
        });
        (client, task)
    }

    fn successful_project_server() -> (Client, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let task = std::thread::spawn(move || {
            let result = serde_json::json!({
                "type": "result", "result": {
                    "id": "created", "cwd": "/w", "status": "idle",
                    "updated": "2026-10-19T00:00:00Z",
                    "workspace": {"id": "created", "path": "/w", "branch": "ev/created",
                        "repository": "host/repo", "endpoint_hash": "pin"},
                    "provisioning": {"ready": true, "commit": "abc"}
                }
            });
            // queue progress immediately before completion so it can reach the UI late.
            let body = format!(
                "{}{}\n",
                "{\"type\":\"progress\",\"message\":\"setting up\"}\n".repeat(8),
                result
            );
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "POST /v1/project-sessions HTTP/1.1");
            let mut length = 0;
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes).unwrap();
            let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(request["id"], "created");
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        (client, task)
    }

    #[gpui::test(iterations = 20)]
    fn creation_success_selects_session_and_clears_notice(cx: &mut TestAppContext) {
        for already_selected in [false, true] {
            let (client, task) = successful_project_server();
            let (tx, rx) = async_channel::bounded(1);
            drop(tx);
            let (root, cx) = cx.add_window_view(|_, cx| {
                let mut root = Root::with_feed(
                    None,
                    rx,
                    super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                    cx,
                );
                if already_selected {
                    root.selected = Some(("mac".into(), "created".into()));
                }
                root.project_attempt = Some(Attempt {
                    machine: "mac".into(),
                    target: "host/repo on mac".into(),
                    client,
                    request: ProjectCreate {
                        id: "created".into(),
                        alias: "a".into(),
                        repository: "host/repo".into(),
                        endpoint_hash: "pin".into(),
                        settings: ev_protocol::Settings::default(),
                        ..ProjectCreate::default()
                    },
                    cancel: Arc::new(AtomicBool::new(false)),
                    running: false,
                });
                root
            });
            cx.update(|window, cx| {
                root.update(cx, |root, cx| {
                    root.retry_project(window, cx);
                    assert!(root.project_attempt.as_ref().unwrap().running);
                    assert!(root.notice.as_ref().unwrap().contains("Provisioning"));
                });
            });
            cx.run_until_parked();
            task.join().unwrap();
            root.update(cx, |root, _| {
                assert_eq!(root.selected, Some(("mac".into(), "created".into())));
                assert!(root.project_attempt.is_none());
                assert!(
                    root.notice.is_none(),
                    "success must clear notice: {:?}",
                    root.notice
                );
            });
            // drain any remaining progress updates after the successful selection.
            cx.run_until_parked();
            root.update(cx, |root, _| {
                assert!(root.notice.is_none(), "late progress restored the notice");
            });
        }
    }

    #[gpui::test]
    fn empty_retry_keeps_original_remote_after_listing_changes(cx: &mut TestAppContext) {
        let (client, task) = cwd_server(true, 3);
        let (tx, rx) = async_channel::bounded(1);
        drop(tx);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            let mut machines = super::super::fixture::listing(std::iter::empty());
            machines[0].server.machine = "remote".into();
            machines[0].server.local = false;
            machines[0].server.client = client;
            root.machines = Ok(machines);
            root.replace();
            root
        });
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.prepare_managed("remote".into(), None, window, cx);
            });
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            let attempt = root
                .project_attempt
                .as_ref()
                .expect("failed creation stays retryable");
            assert!(!attempt.running);
            assert!(
                root.notice
                    .as_ref()
                    .unwrap()
                    .contains("Retry uses original ID")
            );
            assert!(root.selected.is_none());
            // replacing discovery must not replace the attempt's executing client.
            root.machines = Ok(super::super::fixture::listing(std::iter::empty()));
            root.replace();
            cx.notify();
        });
        cx.update(|window, cx| {
            root.update(cx, |root, cx| root.retry_project(window, cx));
        });
        cx.run_until_parked();
        root.update(cx, |root, _| {
            assert!(!root.project_attempt.as_ref().unwrap().running);
            assert!(root.selected.is_none());
            assert!(
                root.notice.as_ref().unwrap().contains("500"),
                "retry must reach the original server: {:?}",
                root.notice
            );
        });
        // both POST responses arrived, so the server has no network work left.
        let requests = task.join().unwrap();
        assert_eq!(requests[0].0.trim(), "GET /v1/info HTTP/1.1");
        for (path, body) in &requests[1..] {
            assert_eq!(path.trim(), "POST /v1/project-sessions HTTP/1.1");
            assert_eq!(body["empty"], true);
            assert_eq!(body["settings"]["model"], "first");
            assert!(body.get("cwd").is_none());
        }
    }

    #[gpui::test]
    fn composer_new_posts_same_cwd_and_settings_with_or_without_catalog(cx: &mut TestAppContext) {
        let (client, task) = cwd_server(false, 3);
        let (tx, rx) = async_channel::bounded(1);
        drop(tx);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            let mut source = super::super::fixture::session(0);
            source.cwd = "/managed/edited".into();
            source.repo = "host/repo".into();
            let mut machines = super::super::fixture::listing(std::iter::once(source));
            machines[0].server.client = client;
            machines[0].projects = Ok(vec![ev_client::ConfiguredProject {
                alias: "a".into(),
                repository: "https://host/repo".into(),
                base_branch: "main".into(),
                repository_key: "host/repo".into(),
                endpoint_hash: "pin".into(),
            }]);
            root.machines = Ok(machines);
            root.replace();
            root
        });
        for mode in 0..3 {
            cx.update(|_, cx| {
                root.update(cx, |root, cx| {
                    root.notice = None;
                    if mode != 0 {
                        root.machines.as_mut().unwrap()[0]
                            .sessions
                            .as_mut()
                            .unwrap()[0]
                            .workspace = Some(ev_protocol::WorkspaceIntent {
                            repository: "host/repo".into(),
                            ..Default::default()
                        });
                    }
                    if mode == 2 {
                        root.placements.projects.clear();
                    }
                    root.request_new(
                        crate::session::RequestNew {
                            machine: "mac".into(),
                            repository: (mode != 0).then(|| "host/repo".into()),
                            request: ev_client::Create {
                                id: format!("same-{mode}"),
                                cwd: "/managed/edited".into(),
                                model: "picked".into(),
                                effort: "high".into(),
                                permissions: "allow".into(),
                            },
                        },
                        cx,
                    );
                    assert!(
                        root.notice.is_none(),
                        "same-cwd new must not consult catalog: {:?}",
                        root.notice
                    );
                });
            });
            cx.run_until_parked();
        }
        for (path, body) in task.join().unwrap() {
            assert_eq!(path.trim(), "POST /v1/sessions HTTP/1.1");
            assert_eq!(body["cwd"], "/managed/edited");
            assert_eq!(body["model"], "picked");
            assert_eq!(body["effort"], "high");
            assert_eq!(body["permissions"], "allow");
        }
    }

    #[gpui::test]
    fn unconfigured_project_starts_in_the_rows_directory(cx: &mut TestAppContext) {
        let (client, task) = cwd_server(false, 3);
        let (tx, rx) = async_channel::bounded(1);
        drop(tx);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            let mut source = super::super::fixture::session(0);
            source.cwd = "/u/ws/pr-1".into();
            source.repo = "host/repo".into();
            let mut machines = super::super::fixture::listing(std::iter::once(source));
            machines[0].server.client = client;
            root.machines = Ok(machines);
            root.replace();
            // a checkout elsewhere must not move a machine row's session.
            root.placements.projects.insert(
                "host/repo".into(),
                crate::placement::Placement {
                    choices: vec![crate::placement::Choice {
                        machine: "mac".into(),
                        cwd: Some("/u/ev".into()),
                        online: true,
                        load: None,
                        why: "",
                        preferred: false,
                        project: None,
                    }],
                },
            );
            root
        });
        for _ in 0..3 {
            cx.update(|window, cx| {
                root.update(cx, |root, cx| {
                    root.notice = None;
                    root.start_project("host/repo", Some("mac"), "/u/ws/pr-1".into(), window, cx);
                    assert!(root.notice.is_none(), "{:?}", root.notice);
                });
            });
            cx.run_until_parked();
        }
        for (path, body) in task.join().unwrap() {
            assert_eq!(path.trim(), "POST /v1/sessions HTTP/1.1");
            assert_eq!(body["cwd"], "/u/ws/pr-1");
        }
    }

    #[gpui::test]
    fn unavailable_selected_machine_does_not_use_other_auto_host(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::bounded(1);
        drop(tx);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                let choice = |machine: &str, online| crate::placement::Choice {
                    machine: machine.into(),
                    online,
                    cwd: None,
                    load: None,
                    why: "",
                    preferred: false,
                    project: Some(ev_client::ConfiguredProject {
                        alias: format!("{machine}-alias"),
                        repository: "https://host/repo".into(),
                        base_branch: "main".into(),
                        repository_key: "host/repo".into(),
                        endpoint_hash: format!("{machine}-pin"),
                    }),
                };
                root.placements.projects.insert(
                    "host/repo".into(),
                    crate::placement::Placement {
                        choices: vec![choice("mac", true), choice("xps", false)],
                    },
                );
                assert_eq!(
                    root.placements.projects["host/repo"]
                        .auto()
                        .unwrap()
                        .machine,
                    "mac"
                );
                for catalog_failed in [false, true] {
                    if catalog_failed {
                        root.placements
                            .projects
                            .get_mut("host/repo")
                            .unwrap()
                            .choices[1]
                            .project = None;
                    }
                    root.start_project("host/repo", Some("xps"), String::new(), window, cx);
                    assert!(root.notice.as_ref().unwrap().contains("No eligible server"));
                    assert!(root.project_preparing.is_none());
                    assert!(root.project_attempt.is_none());
                }
            });
        });
    }

    #[gpui::test]
    fn retained_failed_a_allows_b_post_with_new_id(cx: &mut TestAppContext) {
        let (client, task) = cwd_server(true, 2);
        let (tx, rx) = async_channel::bounded(1);
        drop(tx);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            let mut machines = super::super::fixture::listing(std::iter::empty());
            machines[0].server.client = client;
            root.machines = Ok(machines);
            root.project_attempt = Some(Attempt {
                machine: "mac".into(),
                target: "unreachable A".into(),
                client: Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test"),
                request: ProjectCreate {
                    id: "a-original".into(),
                    alias: "old".into(),
                    repository: "host/old".into(),
                    endpoint_hash: "old-pin".into(),
                    settings: ev_protocol::Settings::default(),
                    ..ProjectCreate::default()
                },
                cancel: Arc::new(AtomicBool::new(false)),
                running: false,
            });
            install_project(&mut root);
            root
        });
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.cancel_project(cx);
                root.retain_project(cx);
                root.start_project("host/repo", Some("mac"), String::new(), window, cx);
            });
        });
        cx.run_until_parked();
        let requests = task.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].0.trim(), "POST /v1/project-sessions HTTP/1.1");
        assert_ne!(requests[1].1["id"], "a-original");
        assert_eq!(requests[1].1["repository"], "host/repo");
        root.update(cx, |root, _| {
            assert_eq!(root.retained_projects[0].request.id, "a-original");
            assert_eq!(root.retained_projects[0].request.endpoint_hash, "old-pin");
            assert_eq!(
                root.project_attempt.as_ref().unwrap().request.id,
                requests[1].1["id"].as_str().unwrap()
            );
        });
    }

    fn install_project(root: &mut Root) {
        root.placements.projects.insert(
            "host/repo".into(),
            crate::placement::Placement {
                choices: vec![crate::placement::Choice {
                    machine: "mac".into(),
                    cwd: None,
                    online: true,
                    load: None,
                    why: "",
                    preferred: false,
                    project: Some(ev_client::ConfiguredProject {
                        alias: "a".into(),
                        repository: "https://host/repo".into(),
                        base_branch: "main".into(),
                        repository_key: "host/repo".into(),
                        endpoint_hash: "pin".into(),
                    }),
                }],
            },
        );
    }

    #[gpui::test]
    fn retained_attempt_is_visible_without_navigation_notice(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::bounded(1);
        drop(tx);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(cx, |root, cx| {
            root.project_attempt = Some(Attempt {
                machine: "mac".into(), target: "host/repo on mac".into(),
                client: Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test"),
                request: ProjectCreate { id: "original-id".into(), alias: "a".into(), repository: "host/repo".into(), endpoint_hash: "pin".into(), settings: ev_protocol::Settings::default(), ..ProjectCreate::default() },
                cancel: Arc::new(AtomicBool::new(false)), running: false,
            });
            let client = root.project_attempt.as_ref().unwrap().client.clone();
            root.select("mac".into(), "another-session".into(), client, cx);
            assert!(root.notice.is_none());
            let (rows, _) = root.side_rows(None);
            assert!(rows.iter().any(|r| matches!(&r.side, super::super::sidebar::Side::ProjectAttempt(s, _) if s.contains("original-id"))));
            root.notice = Some("Unrelated navigation message".into());
            let (rows, _) = root.side_rows(None);
            assert!(rows.iter().any(|r| matches!(&r.side, super::super::sidebar::Side::ProjectAttempt(s, _) if s.contains("original-id"))));
        });
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                install_project(root);
                root.machines = Ok(super::super::fixture::listing(std::iter::empty()));
                root.project_attempt.as_mut().unwrap().running = true;
                root.start_project("host/repo", Some("mac"), String::new(), window, cx);
                assert!(
                    root.project_preparing.is_none(),
                    "no new attempt while one runs"
                );
                root.cancel_project(cx);
                root.retain_project(cx);
                assert!(root.project_attempt.is_some(), "active cancellation cannot release identity");
                assert!(root.project_attempt.as_ref().unwrap().cancel.load(Ordering::Relaxed));
                root.project_attempt.as_mut().unwrap().running = false;
                root.start_project("host/repo", Some("mac"), String::new(), window, cx);
                assert!(root.project_preparing.is_some(), "a new start is a new attempt");
                assert!(root.project_attempt.is_none());
                assert_eq!(
                    root.retained_projects[0].request.id, "original-id",
                    "the stopped attempt stays retryable"
                );
                let (rows, _) = root.side_rows(None);
                assert!(rows.iter().any(|r| matches!(&r.side, super::super::sidebar::Side::ProjectAttempt(s, Some(0)) if s.contains("original-id"))));
                root.start_project("host/repo", Some("mac"), String::new(), window, cx);
                assert_eq!(root.retained_projects.len(), 1, "no second attempt while one prepares");
                assert_eq!(root.retained_projects[0].request.id, "original-id");
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                assert!(root.project_preparing.is_none());
                root.resume_project(0, window, cx);
                let a = root.project_attempt.as_ref().unwrap();
                assert_eq!(a.request.id, "original-id");
                assert!(a.running);
                let cancel = a.cancel.clone();
                root.retry_project(window, cx);
                assert!(
                    Arc::ptr_eq(&cancel, &root.project_attempt.as_ref().unwrap().cancel),
                    "duplicate retry must not start a worker"
                );
                assert!(root.retained_projects.is_empty());
            });
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert!(!root.project_attempt.as_ref().unwrap().running);
            assert_eq!(
                root.project_attempt.as_ref().unwrap().request.id,
                "original-id"
            );
            root.discard_project(None, cx);
            assert!(
                root.project_attempt.is_none(),
                "a stopped attempt can be discarded"
            );
        });
    }
}
