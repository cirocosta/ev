use gpui::Context;

use super::Root;
use super::starting::Plan;

impl Root {
    pub(super) fn start_project(
        &mut self,
        key: &str,
        machine: Option<&str>,
        _cwd: String,
        cx: &mut Context<Self>,
    ) {
        self.draft_for_project(key, machine, cx);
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
    fn general_group_routes_to_retained_prompt_without_setup(cx: &mut TestAppContext) {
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
            assert!(root.new_session.is_some());
            assert!(
                root.setups.is_empty(),
                "opening a prompt must not provision"
            );
            root.start_project(
                super::super::listing::GENERAL_KEY,
                Some("mac"),
                "/must/not/reuse".into(),
                cx,
            );
            assert!(root.setups.is_empty());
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
    fn project_and_general_starts_defer_all_provisioning(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            let mut machines = super::super::fixture::listing(std::iter::empty());
            machines[0].work_projects = Ok(vec![ev_client::WorkProject {
                id: "01234567890123456789012345678901".into(),
                name: "Research".into(),
                description: None,
            }]);
            root.machines = Ok(machines);
            root
        });
        root.update(cx, |root, cx| {
            root.start_project(
                "\0project:01234567890123456789012345678901",
                Some("mac"),
                "/must/not/reuse".into(),
                cx,
            );
            assert!(matches!(root.page, Some(super::super::Page::NewSession(_))));
            assert!(root.setups.is_empty());
            assert!(root.new_session.as_ref().unwrap().read(cx).has_draft(cx));
            assert!(root.keep_drafts(cx));
        });
    }
}
