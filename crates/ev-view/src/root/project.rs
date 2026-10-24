use gpui::Context;

use super::Root;
use super::starting::Plan;

impl Root {
    pub(super) fn start_project(
        &mut self,
        key: &str,
        machine: Option<&str>,
        cwd: String,
        cx: &mut Context<Self>,
    ) {
        let machine = machine.filter(|m| !m.is_empty());
        if key == super::listing::GENERAL_KEY {
            if let Some(machine) = machine {
                self.start_general(Some(machine), cx);
            } else {
                self.show_directory(cx);
            }
            return;
        }
        let Some(placement) = self
            .placements
            .projects
            .get(key)
            .filter(|p| p.choices.iter().any(|c| c.project.is_some()))
        else {
            // a project no server configures starts where it always did:
            // in the row's directory, or where Auto places it.
            if let Some(machine) = machine {
                self.new_session(machine.to_string(), cwd, cx);
            } else if let Some(choice) = self
                .placements
                .projects
                .get(key)
                .and_then(|p| p.auto())
                .cloned()
            {
                let cwd = choice.cwd.unwrap_or(cwd);
                self.new_session(choice.machine, cwd, cx);
            }
            return;
        };
        let choice = machine.map_or_else(
            || placement.auto(),
            |m| placement.choices.iter().find(|c| c.machine == m),
        );
        let Some(choice) = choice.filter(|c| c.usable()).cloned() else {
            self.report(
                "failed",
                "Could not start session",
                "No eligible server; refresh catalog or upgrade server (no cwd fallback)",
                cx,
            );
            cx.notify();
            return;
        };
        let Some(target) = choice.project else {
            self.new_session(choice.machine, choice.cwd.unwrap_or(cwd), cx);
            return;
        };
        let Some(client) = self.client(&choice.machine) else {
            self.report(
                "failed",
                "Could not start session",
                format!("{} is not reachable", choice.machine),
                cx,
            );
            cx.notify();
            return;
        };
        // each start is a new attempt with a new ID, as `ev --project` is;
        // its defaults resolve off the window's thread and stay pinned.
        let plan = Plan::Project {
            target,
            request: None,
        };
        self.start_setup(choice.machine, client, plan, cx);
    }

    pub(super) fn request_new(
        &mut self,
        request: crate::session::RequestNew,
        cx: &mut Context<Self>,
    ) {
        // /new carries its mode and picked settings without project placement.
        let Some(client) = self.client(&request.machine) else {
            return;
        };
        self.start_setup(request.machine, client, Plan::Plain(request.request), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_client::Client;
    use gpui::TestAppContext;

    #[gpui::test]
    fn general_group_routes_cross_machine_to_selection_and_explicit_to_setup(
        cx: &mut TestAppContext,
    ) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(std::iter::empty()));
            root
        });
        root.update(cx, |root, cx| {
            root.start_project(
                super::super::listing::GENERAL_KEY,
                None,
                "/must/not/reuse".into(),
                cx,
            );
            assert!(root.directory_session.is_some());
            assert!(
                root.setups.is_empty(),
                "cross-machine General must ask, even with a local host"
            );
            root.start_project(
                super::super::listing::GENERAL_KEY,
                Some("mac"),
                "/must/not/reuse".into(),
                cx,
            );
            assert_eq!(root.setups.len(), 1);
        });
    }

    fn cwd_server(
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
                socket
                    .write_all(b"HTTP/1.1 500 Error\r\nContent-Length: 0\r\n\r\n")
                    .unwrap();
            }
            requests
        });
        (client, task)
    }

    /// Answers the info call, then provisions the project session it is
    /// asked for, with progress queued right before the result.
    fn project_server() -> (Client, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let task = std::thread::spawn(move || {
            for expected in [
                "GET /v1/info HTTP/1.1",
                "POST /v1/project-sessions HTTP/1.1",
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.trim(), expected);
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
                let body = if length == 0 {
                    r#"{"api":4,"machine":"host","capabilities":["projects"]}"#.to_string()
                } else {
                    let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    let id = request["id"].as_str().unwrap();
                    let result = serde_json::json!({
                        "type": "result", "result": {
                            "id": id, "cwd": "/w", "status": "idle",
                            "updated": "2026-10-19T00:00:00Z",
                            "workspace": {"id": id, "path": "/w", "branch": "ev/w",
                                "repository": "host/repo", "endpoint_hash": "pin"},
                            "provisioning": {"ready": true, "commit": "abc"}
                        }
                    });
                    format!(
                        "{}{result}\n",
                        "{\"type\":\"progress\",\"message\":\"setting up\"}\n".repeat(8)
                    )
                };
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (client, task)
    }

    #[gpui::test(iterations = 10)]
    fn project_start_shows_setup_then_opens_the_session(cx: &mut TestAppContext) {
        let (client, task) = project_server();
        let (_, rx) = async_channel::bounded(1);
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
            install_project(&mut root);
            root
        });
        let id = cx.update(|_, cx| {
            root.update(cx, |root, cx| {
                root.start_project("host/repo", Some("mac"), String::new(), cx);
                assert_eq!(root.setups.len(), 1);
                assert!(root.shows_setup(&root.setups[0].id));
                root.setups[0].id.clone()
            })
        });
        cx.run_until_parked();
        task.join().unwrap();
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert_eq!(root.selected, Some(("mac".into(), id)));
            assert!(root.setups.is_empty());
            assert!(
                root.inbox.read(cx).all().next().is_none(),
                "late progress says nothing"
            );
        });
    }

    #[gpui::test]
    fn composer_new_posts_same_cwd_and_settings_with_or_without_catalog(cx: &mut TestAppContext) {
        let (client, task) = cwd_server(3);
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
                                general: false,
                                id: format!("same-{mode}"),
                                cwd: "/managed/edited".into(),
                                provider: "ai-model-router".into(),
                                model: "picked".into(),
                                effort: "high".into(),
                                permissions: "allow".into(),
                                ..ev_client::Create::default()
                            },
                        },
                        cx,
                    );
                    assert!(
                        root.inbox.read(cx).all().next().is_none(),
                        "same-cwd new must not consult catalog: {:?}",
                        root.inbox.read(cx).all().collect::<Vec<_>>()
                    );
                });
            });
            cx.run_until_parked();
        }
        for (path, body) in task.join().unwrap() {
            assert_eq!(path.trim(), "POST /v1/sessions HTTP/1.1");
            assert_eq!(body["cwd"], "/managed/edited");
            assert_eq!(body["provider"], "ai-model-router");
            assert_eq!(body["model"], "picked");
            assert_eq!(body["effort"], "high");
            assert_eq!(body["permissions"], "allow");
        }
    }

    #[gpui::test]
    fn unconfigured_project_starts_in_the_rows_directory(cx: &mut TestAppContext) {
        let (client, task) = cwd_server(3);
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
            cx.update(|_, cx| {
                root.update(cx, |root, cx| {
                    root.start_project("host/repo", Some("mac"), "/u/ws/pr-1".into(), cx);
                    assert!(
                        root.inbox.read(cx).all().next().is_none(),
                        "{:?}",
                        root.inbox.read(cx).all().collect::<Vec<_>>()
                    );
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
        cx.update(|_, cx| {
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
                    root.start_project("host/repo", Some("xps"), String::new(), cx);
                    assert!(
                        root.inbox
                            .read(cx)
                            .all()
                            .next()
                            .unwrap()
                            .1
                            .detail
                            .contains("No eligible server")
                    );
                    assert!(root.setups.is_empty());
                }
            });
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
}
