use ev_gui::Context;

use super::Root;
use super::starting::Plan;

#[derive(Clone)]
pub(super) enum Drag {
    Session(super::Key),
}
impl ev_gui::Render for Drag {
    fn render(
        &mut self,
        _: &mut ev_gui::Window,
        _: &mut Context<Self>,
    ) -> impl ev_gui::IntoElement {
        use ev_gui::{ParentElement as _, Styled as _};
        ev_gui::div()
            .px_2()
            .py_1()
            .bg(crate::theme::raised())
            .text_color(crate::theme::text())
            .child(match self {
                Self::Session(_) => "Move conversation",
            })
    }
}

impl Root {
    pub(super) fn can_move_project(&self, key: &super::Key) -> bool {
        self.listed(key)
            .is_some_and(|s| s.parent.is_none() && !super::archived(s))
    }

    pub(super) fn move_project_targets(&self, key: &super::Key) -> Vec<&ev_client::WorkProject> {
        if !self.can_move_project(key) {
            return Vec::new();
        }
        let Some(session) = self.listed(key) else {
            return Vec::new();
        };
        self.machines
            .as_ref()
            .ok()
            .and_then(|machines| machines.iter().find(|m| m.server.machine == key.0))
            .and_then(|m| m.work_projects.as_ref().ok())
            .into_iter()
            .flatten()
            .filter(|p| {
                !p.archived
                    && (session.project_id.as_ref() != Some(&p.id)
                        || self
                            .project_moves
                            .get(key)
                            .is_some_and(|r| r.project_id == p.id))
            })
            .collect()
    }

    pub(super) fn drop_project_session(
        &mut self,
        key: &super::Key,
        group: &super::sidebar::Group,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = group.key.strip_prefix(super::listing::PROJECT_PREFIX) else {
            return;
        };
        let Some(session) = self.listed(key) else {
            return;
        };
        if group.machine.as_ref().is_some_and(|m| m != &key.0)
            || !self.can_move_project(key)
            || (self
                .project_moves
                .get(key)
                .is_none_or(|r| r.project_id != id)
                && !self.move_project_targets(key).iter().any(|p| p.id == id))
        {
            self.report("failed", "Could not move conversation", "Only a root normal conversation can move to an active project on its executing machine. Working directories and files never move.", cx);
            return;
        }
        let request = match self.project_moves.get(key) {
            Some(request) if request.project_id != id => {
                self.report("failed", "Move response uncertain", "Choose the previous target again to reconcile the exact request before choosing another project.", cx);
                return;
            }
            Some(request) => request.clone(),
            None => ev_protocol::ProjectAssociation {
                request_id: ev_client::new_input_id(),
                expected_revision: session.project_revision,
                project_id: id.into(),
            },
        };
        let Some(client) = self.client(&key.0) else {
            return;
        };
        self.project_moves.insert(key.clone(), request.clone());
        let key = key.clone();
        let retained = request.clone();
        cx.spawn(async move |this, cx| {
            let target = key.1.clone();
            let result = cx.background_executor().spawn(async move { client.associate_project(&target, &request) }).await;
            let _ = this.update(cx, |root, cx| {
                match result {
                    Ok(ack) => {
                        root.clear_project_move(&key, &retained);
                        if let Some(session) = root.listed_mut(&key)
                            && ack.current_revision >= session.project_revision {
                            session.project_id = Some(ack.current_project_id);
                            session.project_revision = ack.current_revision;
                        }
                        root.place_projects();
                    }
                    Err(error) => {
                        // definite refusals did not accept this request; transport errors retain its identity.
                        if matches!(error.code(), Some("invalid" | "conflict" | "not_controller" | "closed" | "not_found" | "forbidden")) { root.clear_project_move(&key, &retained); }
                        root.report("failed", "Could not move conversation", format!("{error}. No local grouping override was applied. If the response was lost, choose the same project again to retry the exact request."), cx);
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn clear_project_move(&mut self, key: &super::Key, request: &ev_protocol::ProjectAssociation) {
        if self.project_moves.get(key) == Some(request) {
            self.project_moves.remove(key);
        }
    }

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
    use ev_gui::{AppContext as _, TestAppContext};

    fn drag_root(
        cx: &mut TestAppContext,
        client: Option<Client>,
        with_session: bool,
    ) -> (ev_gui::Entity<Root>, &mut ev_gui::VisualTestContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            let mut machines = super::super::fixture::listing(
                with_session
                    .then(|| super::super::fixture::session(5))
                    .into_iter(),
            );
            machines[0].work_projects = Ok(vec![ev_client::WorkProject {
                archived: false,
                id: "f".repeat(32),
                name: "Research".into(),
                description: None,
            }]);
            if let Some(client) = client {
                machines[0].server.client = client;
            }
            root.machines = Ok(machines);
            if with_session {
                root.reveal("mac", &format!("{:032x}", 5));
            }
            root
        });
        cx.simulate_resize(ev_gui::size(ev_gui::px(1000.), ev_gui::px(800.)));
        root.update(cx, |root, cx| {
            root.place_projects();
            cx.notify();
        });
        draw_drag(cx);
        (root, cx)
    }

    fn draw_drag(cx: &mut ev_gui::VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
    }

    const DRAG_SESSION: &str = "mac/00000000000000000000000000000005";

    fn drag_between(cx: &mut ev_gui::VisualTestContext, from: &'static str, to: &'static str) {
        let from = cx.debug_bounds(from).expect("drag source visible").center();
        let to = cx.debug_bounds(to).expect("drop target visible").center();
        let modifiers = ev_gui::Modifiers::default();
        cx.simulate_mouse_move(from, None, modifiers);
        cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
        cx.simulate_mouse_move(
            from + ev_gui::point(ev_gui::px(12.), ev_gui::px(0.)),
            Some(ev_gui::MouseButton::Left),
            modifiers,
        );
        draw_drag(cx);
        cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
        draw_drag(cx);
        cx.simulate_mouse_up(to, ev_gui::MouseButton::Left, modifiers);
        draw_drag(cx);
    }

    #[ev_gui::test]
    fn sidebar_session_drag_to_archive_opens_review_without_archiving(cx: &mut TestAppContext) {
        let (root, cx) = drag_root(cx, None, true);
        let id = format!("{:032x}", 5);
        drag_between(cx, DRAG_SESSION, "archive-library");
        root.read_with(cx, |root, _| {
            assert!(root.archive_review.is_some());
            assert_eq!(root.archive_review_key, Some(("mac".into(), id.clone())));
            assert_eq!(root.listed(&("mac".into(), id)).unwrap().status, "idle");
        });
    }

    #[ev_gui::test]
    fn selected_project_menu_requires_archive_scope_confirmation(cx: &mut TestAppContext) {
        let project = ev_client::WorkProject {
            archived: false,
            id: "f".repeat(32),
            name: "Research".into(),
            description: None,
        };
        let (client, requests) = super::super::archive_review::tests::stub(vec![
            (200, serde_json::json!([])),
            (200, serde_json::json!([project])),
        ]);
        let (root, cx) = drag_root(cx, Some(client), false);
        for selector in [
            "session-filters-project",
            "session-filter-choice/project/\0project:ffffffffffffffffffffffffffffffff",
            "session-filters-more",
            "session-filter-choice/archive-project",
        ] {
            let at = cx
                .debug_bounds(selector)
                .expect("project archive control")
                .center();
            cx.simulate_click(at, ev_gui::Modifiers::default());
            draw_drag(cx);
        }
        root.read_with(cx, |root, cx| {
            assert!(root.project_archive.is_some());
            let review = root.archive_review.as_ref().unwrap().read(cx);
            assert!(
                review
                    .confirmation
                    .as_ref()
                    .unwrap()
                    .contains("catalog-only")
            );
            assert!(!review.working());
        });
        assert_eq!(
            requests.join().unwrap().len(),
            2,
            "selecting the action must not PUT catalog state"
        );
    }

    #[ev_gui::test]
    fn filtered_session_menu_posts_identity_without_moving_files(cx: &mut TestAppContext) {
        let project_id = "f".repeat(32);
        let (client, requests) = super::super::archive_review::tests::stub(vec![(
            200,
            serde_json::json!({"request":{"request_id":"a".repeat(32),"expected_revision":0,"project_id":project_id},"revision":1,"current_revision":1,"current_project_id":project_id}),
        )]);
        let (root, cx) = drag_root(cx, Some(client), true);
        let id = format!("{:032x}", 5);
        root.update(cx, |root, cx| {
            root.session_filter_event(
                &super::super::session_filters::Event::Project(Some(format!(
                    "\0project:{}",
                    super::super::fixture::project_id(5)
                ))),
                cx,
            );
        });
        draw_drag(cx);
        open_move_picker(&root, cx);
        let at = cx
            .debug_bounds("move-project/ffffffffffffffffffffffffffffffff")
            .unwrap()
            .center();
        cx.simulate_click(at, ev_gui::Modifiers::default());
        draw_drag(cx);
        root.read_with(cx, |root, _| {
            let session = root.listed(&("mac".into(), id)).unwrap();
            assert_eq!(session.project_id.as_deref(), Some(project_id.as_str()));
            assert_eq!(session.cwd, "/Users/x/workspace/project-5");
        });
        let requests = requests.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["project_id"], project_id);
        assert_eq!(requests[0]["expected_revision"], 0);
        assert_eq!(requests[0]["request_id"].as_str().unwrap().len(), 32);
    }

    fn open_move_picker(root: &ev_gui::Entity<Root>, cx: &mut ev_gui::VisualTestContext) {
        let at = cx.debug_bounds(DRAG_SESSION).unwrap().center();
        cx.simulate_mouse_down(at, ev_gui::MouseButton::Right, ev_gui::Modifiers::default());
        cx.simulate_mouse_up(at, ev_gui::MouseButton::Right, ev_gui::Modifiers::default());
        draw_drag(cx);
        assert!(root.read_with(cx, |root, _| root.menu.is_some()));
        let at = cx
            .debug_bounds("session-menu-move-project")
            .unwrap()
            .center();
        cx.simulate_click(at, ev_gui::Modifiers::default());
        draw_drag(cx);
    }

    #[ev_gui::test]
    fn session_menu_moves_project_without_moving_files(cx: &mut TestAppContext) {
        let project_id = "f".repeat(32);
        let (client, requests) = super::super::archive_review::tests::stub(vec![(
            200,
            serde_json::json!({"request":{"request_id":"a".repeat(32),"expected_revision":0,"project_id":project_id},"revision":1,"current_revision":1,"current_project_id":project_id}),
        )]);
        let (root, cx) = drag_root(cx, Some(client), true);
        open_move_picker(&root, cx);
        let at = cx
            .debug_bounds("move-project/ffffffffffffffffffffffffffffffff")
            .unwrap()
            .center();
        cx.simulate_click(at, ev_gui::Modifiers::default());
        draw_drag(cx);
        root.read_with(cx, |root, _| {
            let session = root.listed(&("mac".into(), format!("{:032x}", 5))).unwrap();
            assert_eq!(session.project_id.as_deref(), Some(project_id.as_str()));
            assert_eq!(session.cwd, "/Users/x/workspace/project-5");
            assert!(root.menu.is_none());
        });
        let requests = requests.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["project_id"], project_id);
        assert_eq!(requests[0]["expected_revision"], 0);
    }

    #[ev_gui::test]
    fn move_picker_filters_catalog_and_revalidates_stale_selection(cx: &mut TestAppContext) {
        let (root, cx) = drag_root(cx, None, true);
        let key = ("mac".into(), format!("{:032x}", 5));
        root.update(cx, |root, _| {
            let machines = root.machines.as_mut().unwrap();
            let mut archived = machines[0].work_projects.as_ref().unwrap()[0].clone();
            archived.id = "a".repeat(32);
            archived.archived = true;
            machines[0].work_projects.as_mut().unwrap().push(archived);
            let mut foreign = machines[0].clone();
            foreign.server.machine = "foreign".into();
            foreign.work_projects.as_mut().unwrap()[0].id = "b".repeat(32);
            machines.push(foreign);
        });
        open_move_picker(&root, cx);
        assert!(
            cx.debug_bounds("move-project/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
                .is_none()
        );
        assert!(
            cx.debug_bounds("move-project/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
                .is_none()
        );
        let at = cx
            .debug_bounds("move-project/ffffffffffffffffffffffffffffffff")
            .unwrap()
            .center();
        // keep the rendered click handler, but invalidate its target before dispatch.
        root.update(cx, |root, _| {
            root.machines.as_mut().unwrap()[0]
                .work_projects
                .as_mut()
                .unwrap()[0]
                .archived = true;
        });
        cx.simulate_click(at, ev_gui::Modifiers::default());
        draw_drag(cx);
        root.update(cx, |root, cx| {
            assert!(root.project_moves.is_empty());
            assert_eq!(
                root.listed(&key).unwrap().project_id,
                Some(super::super::fixture::project_id(5))
            );
            for catalog in [Ok(Vec::new()), Err("catalog unavailable".into())] {
                root.machines.as_mut().unwrap()[0].work_projects = catalog;
                assert_eq!(
                    root.move_project_targets(&key),
                    [] as [&ev_client::WorkProject; 0]
                );
                root.drop_project_session(
                    &key,
                    &super::super::sidebar::Group::project(format!(
                        "{}{}",
                        super::super::listing::PROJECT_PREFIX,
                        "f".repeat(32)
                    )),
                    cx,
                );
                assert!(root.project_moves.is_empty());
            }
        });
    }

    #[ev_gui::test]
    fn move_picker_requires_root_normal_session_and_excludes_current(cx: &mut TestAppContext) {
        let (root, cx) = drag_root(cx, None, true);
        let key = ("mac".into(), format!("{:032x}", 5));
        root.update(cx, |root, _| {
            root.listed_mut(&key).unwrap().project_id = Some("f".repeat(32));
            assert_eq!(
                root.move_project_targets(&key),
                [] as [&ev_client::WorkProject; 0]
            );
            root.listed_mut(&key).unwrap().project_id = None;
            root.listed_mut(&key).unwrap().general = true;
            assert!(
                root.can_move_project(&key),
                "general sessions are normal conversations"
            );
            root.listed_mut(&key).unwrap().general = false;
            root.listed_mut(&key).unwrap().status = "closed".into();
            assert!(!root.can_move_project(&key));
            root.listed_mut(&key).unwrap().status = "idle".into();
            root.listed_mut(&key).unwrap().parent = Some(ev_protocol::Parent {
                session: "owner".into(),
                machine: "mac".into(),
                call: "call".into(),
            });
            assert!(!root.can_move_project(&key));
        });
    }

    #[ev_gui::test]
    fn move_retry_keeps_exact_identity_and_refuses_switch(cx: &mut TestAppContext) {
        let (client, requests) = super::super::archive_review::tests::stub(vec![
            (500, serde_json::json!({})),
            (500, serde_json::json!({})),
        ]);
        let (root, cx) = drag_root(cx, Some(client), true);
        let key = ("mac".into(), format!("{:032x}", 5));
        let group = super::super::sidebar::Group::project(format!(
            "{}{}",
            super::super::listing::PROJECT_PREFIX,
            "f".repeat(32)
        ));
        root.update(cx, |root, cx| root.drop_project_session(&key, &group, cx));
        draw_drag(cx);
        let request = root.read_with(cx, |root, _| root.project_moves[&key].clone());
        root.update(cx, |root, cx| {
            let mut other = root.machines.as_ref().unwrap()[0]
                .work_projects
                .as_ref()
                .unwrap()[0]
                .clone();
            other.id = "a".repeat(32);
            root.machines.as_mut().unwrap()[0]
                .work_projects
                .as_mut()
                .unwrap()
                .push(other);
            root.drop_project_session(
                &key,
                &super::super::sidebar::Group::project(format!(
                    "{}{}",
                    super::super::listing::PROJECT_PREFIX,
                    "a".repeat(32)
                )),
                cx,
            );
            assert_eq!(root.project_moves[&key], request);
            root.listed_mut(&key).unwrap().project_id = Some("f".repeat(32));
            assert_eq!(
                root.move_project_targets(&key).len(),
                2,
                "current target remains available for exact retry"
            );
            root.machines.as_mut().unwrap()[0].work_projects = Ok(Vec::new());
            assert_eq!(
                root.move_project_targets(&key),
                [] as [&ev_client::WorkProject; 0]
            );
            root.drop_project_session(&key, &group, cx);
        });
        draw_drag(cx);
        let requests = requests.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0], requests[1]);
        assert_eq!(requests[1], serde_json::to_value(request).unwrap());
    }

    #[ev_gui::test]
    fn late_duplicate_move_response_cannot_erase_newer_retry_identity(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(cx, |root, _| {
            let key = ("mac".into(), "session".into());
            let a = ev_protocol::ProjectAssociation {
                request_id: "a".repeat(32),
                expected_revision: 0,
                project_id: "c".repeat(32),
            };
            let b = ev_protocol::ProjectAssociation {
                request_id: "b".repeat(32),
                expected_revision: 1,
                project_id: "d".repeat(32),
            };
            root.project_moves.insert(key.clone(), a.clone());
            root.clear_project_move(&key, &a); // first A completion.
            root.project_moves.insert(key.clone(), b.clone());
            root.clear_project_move(&key, &a); // late duplicate A response.
            assert_eq!(root.project_moves.get(&key), Some(&b));
            root.clear_project_move(&key, &b);
            assert!(!root.project_moves.contains_key(&key));
        });
    }

    #[ev_gui::test]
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

    #[ev_gui::test]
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

            root.machines = Ok(machines);
            root.place_projects();
            root
        });
        for mode in 0..3 {
            cx.update(|_, cx| {
                root.update(cx, |root, cx| {
                    if mode != 0 {
                        root.machines.as_mut().unwrap()[0].sessions_mut().unwrap()[0].workspace =
                            Some(ev_protocol::WorkspaceIntent {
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

    #[ev_gui::test]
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
                archived: false,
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
