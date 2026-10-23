use super::*;
use gpui::TestAppContext;
use std::io::{BufRead, BufReader, Read, Write};

const INFO: &str = r#"{"api":6,"capabilities":["project-management"]}"#;
const PROJECT: &str = r#"{"alias":"ev","repository":"/repo","base_branch":"main","repository_key":"repo","endpoint_hash":"hash"}"#;

type Requests = Vec<(String, serde_json::Value)>;

fn server(status: u16, response: &'static str) -> (Place, std::thread::JoinHandle<Requests>) {
    sequence(vec![(200, INFO), (status, response)])
}

fn sequence(responses: Vec<(u16, &'static str)>) -> (Place, std::thread::JoinHandle<Requests>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test",
    );
    let task = std::thread::spawn(move || {
        responses
            .into_iter()
            .map(|(status, response)| {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(socket.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" { break; }
                    assert!(!line.is_empty(), "incomplete HTTP headers");
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                write!(socket, "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
                (request, serde_json::from_slice(&body).unwrap_or_default())
            })
            .collect()
    });
    (
        Place {
            machine: "mac".into(),
            client,
            local: true,
        },
        task,
    )
}

fn fixture(
    cx: &mut TestAppContext,
    place: Place,
) -> (Entity<ProjectManager>, &mut gpui::VisualTestContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        // construct without places to keep loading separate from the mutation under test.
        let mut manager = ProjectManager::new(Vec::new(), cx);
        manager.places.push(place);
        manager.catalog = Catalog::Ready;
        manager
    });
    view.update(cx, |this, cx| {
        this.edit(None, cx);
        this.alias.update(cx, |e, cx| e.set_text("ev", cx));
        this.repository.update(cx, |e, cx| e.set_text("/repo", cx));
        this.branch.update(cx, |e, cx| e.set_text("main", cx));
    });
    (view, cx)
}

#[gpui::test]
fn enter_in_each_project_field_submits_validation(cx: &mut TestAppContext) {
    let place = Place {
        machine: "test".into(),
        client: Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test"),
        local: true,
    };
    let (view, cx) = fixture(cx, place);
    cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
    for index in 0..3 {
        view.update(cx, |this, cx| {
            this.branch.update(cx, |e, cx| e.set_text("", cx));
            this.error = None;
        });
        cx.update(|window, cx| {
            let this = view.read(cx);
            let field = [&this.alias, &this.repository, &this.branch][index];
            window.focus(&gpui::Focusable::focus_handle(field.read(cx), cx));
        });
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |this, _| {
            assert_eq!(
                this.error.as_deref(),
                Some("Enter an alias, repository and explicit base branch."),
                "field {index}"
            );
            assert!(!this.pending);
        });
    }
}

#[gpui::test]
fn enter_in_project_field_does_not_accept_removal_confirmation(cx: &mut TestAppContext) {
    let place = Place {
        machine: "test".into(),
        client: Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test"),
        local: true,
    };
    let (view, cx) = fixture(cx, place);
    view.update(cx, |this, _| {
        this.original = Some(serde_json::from_str(PROJECT).unwrap());
        this.removing = true;
    });
    cx.update(|window, cx| {
        cx.bind_keys(crate::editor::bindings());
        window.focus(&gpui::Focusable::focus_handle(
            view.read(cx).branch.read(cx),
            cx,
        ));
    });
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |this, _| {
        assert!(this.removing);
        assert!(!this.pending);
        assert!(this.error.is_none());
    });
}

#[gpui::test]
fn failed_save_keeps_editor_content_and_duplicate_pending_save_is_ignored(cx: &mut TestAppContext) {
    let (place, task) = server(409, r#"{"error":"definition changed"}"#);
    let (view, cx) = fixture(cx, place);
    view.update(cx, |this, cx| {
        this.save(false, cx);
        assert!(this.pending);
        this.save(false, cx);
    });
    cx.run_until_parked();
    let requests = task.join().unwrap();
    assert_eq!(requests[1].0, "PUT /v1/projects/ev HTTP/1.1\r\n");
    view.read_with(cx, |this, cx| {
        assert!(!this.pending);
        assert!(this.draft);
        assert!(this.error.is_some());
        assert_eq!(this.alias.read(cx).text(), "ev");
        assert_eq!(this.repository.read(cx).text(), "/repo");
        assert_eq!(this.branch.read(cx).text(), "main");
        assert_eq!(this.projects.len(), 0);
    });
}

#[gpui::test]
fn enter_saves_project_emits_origin_machine_and_finishes_draft(cx: &mut TestAppContext) {
    let (place, task) = server(200, PROJECT);
    let (view, cx) = fixture(cx, place);
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let captured = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &ProjectChanged, _| {
            captured.borrow_mut().push(event.clone());
        })
        .detach();
    });
    cx.update(|window, cx| {
        cx.bind_keys(crate::editor::bindings());
        window.focus(&gpui::Focusable::focus_handle(
            view.read(cx).branch.read(cx),
            cx,
        ));
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let requests = task.join().unwrap();
    assert_eq!(
        requests[1].1,
        serde_json::json!({"definition":{"repository":"/repo","base_branch":"main"},"previous":null})
    );
    view.read_with(cx, |this, _| {
        assert!(!this.pending);
        assert!(!this.draft);
        assert_eq!(this.projects.len(), 1);
    });
    assert_eq!(events.borrow().len(), 1);
    assert_eq!(events.borrow()[0].machine, "mac");
}

#[gpui::test]
fn removal_sends_original_cas_not_edited_fields_and_keeps_other_projects(cx: &mut TestAppContext) {
    let (place, task) = server(200, r#"{"removed":true}"#);
    let (view, cx) = fixture(cx, place);
    view.update(cx, |this, cx| {
        let original: ConfiguredProject = serde_json::from_str(PROJECT).unwrap();
        let mut other = original.clone();
        other.alias = "other".into();
        this.projects = vec![original.clone(), other];
        this.draft = false;
        this.edit(Some(original), cx);
        this.repository
            .update(cx, |e, cx| e.set_text("/changed", cx));
        this.branch.update(cx, |e, cx| e.set_text("changed", cx));
        this.removing = true;
        this.save(true, cx);
    });
    cx.run_until_parked();
    let requests = task.join().unwrap();
    assert_eq!(requests[1].0, "DELETE /v1/projects/ev HTTP/1.1\r\n");
    assert_eq!(
        requests[1].1,
        serde_json::json!({"previous":{"repository":"/repo","base_branch":"main"}})
    );
    view.read_with(cx, |this, _| {
        assert!(!this.removing);
        assert!(!this.draft);
        assert_eq!(this.projects.len(), 1);
        assert_eq!(this.projects[0].alias, "other");
    });
}

#[gpui::test]
fn late_mutation_result_cannot_overwrite_a_new_machine_generation(cx: &mut TestAppContext) {
    let (place, task) = server(200, PROJECT);
    let (view, cx) = fixture(cx, place);
    view.update(cx, |this, cx| {
        this.save(false, cx);
        // force a newer machine generation before the async response is folded.
        this.generation += 1;
        this.places[0].machine = "new-machine".into();
        this.pending = false;
        this.draft = false;
    });
    cx.run_until_parked();
    task.join().unwrap();
    view.read_with(cx, |this, _| {
        assert_eq!(this.projects.len(), 0);
        assert!(!this.draft);
        assert!(!this.pending);
        assert!(this.error.is_none());
    });
}

#[gpui::test]
fn conflict_reload_retains_draft_until_explicit_rebase(cx: &mut TestAppContext) {
    const LATEST: &str = r#"[{"alias":"ev","repository":"/other","base_branch":"release","repository_key":"other","endpoint_hash":"hash"}]"#;
    let (place, task) = sequence(vec![
        (200, INFO),
        (409, r#"{"error":"definition changed"}"#),
        (200, INFO),
        (200, LATEST),
        (200, INFO),
        (200, PROJECT),
    ]);
    let (view, cx) = fixture(cx, place);
    view.update(cx, |this, cx| {
        this.original = Some(serde_json::from_str(PROJECT).unwrap());
        this.save(false, cx);
    });
    cx.run_until_parked();
    view.update(cx, |this, cx| {
        assert!(this.conflict == Some(Conflict::Reload));
        this.save(false, cx);
        assert!(!this.pending);
        this.load(cx);
        this.save(false, cx);
        assert!(!this.pending);
    });
    cx.run_until_parked();
    view.update(cx, |this, cx| {
        assert!(this.conflict == Some(Conflict::Review));
        assert_eq!(this.original.as_ref().unwrap().repository, "/repo");
        assert_eq!(this.repository.read(cx).text(), "/repo");
        assert_eq!(this.branch.read(cx).text(), "main");
        this.save(false, cx);
        assert!(!this.pending);
        this.reconcile(cx);
        assert_eq!(this.original.as_ref().unwrap().repository, "/other");
        this.save(false, cx);
    });
    cx.run_until_parked();
    let requests = task.join().unwrap();
    assert_eq!(requests.len(), 6);
    assert_eq!(
        requests[5].1,
        serde_json::json!({
            "definition":{"repository":"/repo","base_branch":"main"},
            "previous":{"repository":"/other","base_branch":"release"}
        })
    );
}

#[gpui::test]
fn deleted_alias_requires_explicit_recreation_and_cannot_remove(cx: &mut TestAppContext) {
    let (place, task) = sequence(vec![(200, INFO), (200, "[]")]);
    let (view, cx) = fixture(cx, place);
    view.update(cx, |this, cx| {
        this.original = Some(serde_json::from_str(PROJECT).unwrap());
        this.removing = true;
        this.load(cx);
    });
    cx.run_until_parked();
    task.join().unwrap();
    view.update(cx, |this, cx| {
        assert!(this.conflict == Some(Conflict::Review));
        assert!(this.original.is_some());
        assert!(!this.removing);
        this.reconcile(cx);
        assert!(this.original.is_none());
        assert_eq!(this.repository.read(cx).text(), "/repo");
        this.save(true, cx);
        assert!(!this.pending);
    });
}

#[gpui::test]
fn machine_switch_during_load_invalidates_old_catalog(cx: &mut TestAppContext) {
    let (old, old_task) = server(
        200,
        concat!(
            "[",
            r#"{"alias":"old","repository":"/old","base_branch":"main","repository_key":"old","endpoint_hash":"hash"}"#,
            "]"
        ),
    );
    let (mut new, new_task) = server(200, "[]");
    new.machine = "new".into();
    let (view, cx) = cx.add_window_view(|_, cx| ProjectManager::new(Vec::new(), cx));
    view.update(cx, |this, cx| {
        this.places = vec![old, new];
        this.load(cx);
        assert!(this.catalog == Catalog::Loading);
        let generation = this.generation;
        // switch before the old response can update the view.
        this.select_machine(1, cx);
        assert_eq!(this.selected, 1);
        assert!(this.generation > generation);
    });
    cx.run_until_parked();
    old_task.join().unwrap();
    new_task.join().unwrap();
    view.read_with(cx, |this, _| {
        assert_eq!(this.selected, 1);
        assert!(this.catalog == Catalog::Ready);
        assert_eq!(this.projects.len(), 0);
        assert!(this.error.is_none());
    });
}

#[gpui::test]
fn machine_switch_preserves_draft_and_pending_state(cx: &mut TestAppContext) {
    let place = Place {
        machine: "mac".into(),
        client: Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test"),
        local: true,
    };
    let (view, cx) = fixture(cx, place.clone());
    view.update(cx, |this, cx| {
        this.places.push(Place {
            machine: "new".into(),
            ..place
        });
        this.projects.push(serde_json::from_str(PROJECT).unwrap());
        this.error = Some("kept".into());
        for (draft, pending) in [(true, false), (false, true)] {
            this.draft = draft;
            this.pending = pending;
            this.select_machine(1, cx);
            assert_eq!(this.selected, 0);
            assert_eq!(this.generation, 0);
            assert_eq!(this.projects.len(), 1);
            assert_eq!(this.error.as_deref(), Some("kept"));
            assert_eq!(this.alias.read(cx).text(), "ev");
            assert_eq!(this.repository.read(cx).text(), "/repo");
            assert_eq!(this.branch.read(cx).text(), "main");
        }
    });
}

#[gpui::test]
fn catalog_failed_load_is_not_empty_or_unsupported(cx: &mut TestAppContext) {
    let (place, task) = server(500, r#"{"error":"catalog unavailable"}"#);
    let (view, cx) = cx.add_window_view(|_, cx| ProjectManager::new(vec![place], cx));
    cx.run_until_parked();
    task.join().unwrap();
    assert!(cx.debug_bounds("catalog-load-failed").is_some());
    assert!(cx.debug_bounds("catalog-empty").is_none());
    assert!(cx.debug_bounds("catalog-unsupported").is_none());
    assert!(cx.debug_bounds("catalog-reload").is_some());
    view.read_with(cx, |this, _| assert!(this.error.is_some()));
}

#[gpui::test]
fn catalog_reload_failure_labels_retained_rows(cx: &mut TestAppContext) {
    let (place, task) = server(500, r#"{"error":"catalog unavailable"}"#);
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut manager = ProjectManager::new(Vec::new(), cx);
        manager.places.push(place);
        manager
            .projects
            .push(serde_json::from_str(PROJECT).unwrap());
        manager.load(cx);
        manager
    });
    cx.run_until_parked();
    task.join().unwrap();
    assert!(cx.debug_bounds("catalog-previous").is_some());
    assert!(cx.debug_bounds("catalog-unsupported").is_none());
    view.read_with(cx, |this, _| assert_eq!(this.projects.len(), 1));
}

#[gpui::test]
fn catalog_ready_empty_explains_workspaces_above_creation(cx: &mut TestAppContext) {
    let (_view, cx) = cx.add_window_view(|_, cx| {
        let mut manager = ProjectManager::new(Vec::new(), cx);
        manager.places.push(Place {
            machine: "mac".into(),
            client: Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test"),
            local: true,
        });
        manager.catalog = Catalog::Ready;
        // validation errors must not turn a ready catalog into a load failure.
        manager.error = Some("Enter an alias".into());
        manager
    });
    cx.run_until_parked();
    let empty = cx.debug_bounds("catalog-empty").unwrap();
    let create = cx.debug_bounds("catalog-create").unwrap();
    assert!(empty.bottom() <= create.top());
    assert!(cx.debug_bounds("catalog-load-failed").is_none());
}

fn catalog_state_fixture(cx: &mut TestAppContext, state: Catalog, populated: bool) {
    let (_view, cx) = cx.add_window_view(|_, cx| {
        let mut manager = ProjectManager::new(Vec::new(), cx);
        manager.places.push(Place {
            machine: "mac".into(),
            client: Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test"),
            local: true,
        });
        manager.catalog = state;
        if populated {
            manager
                .projects
                .push(serde_json::from_str(PROJECT).unwrap());
        }
        manager
    });
    cx.run_until_parked();
    let selector = if state == Catalog::Loading {
        "catalog-loading"
    } else {
        "catalog-unsupported"
    };
    assert!(cx.debug_bounds(selector).is_some());
    assert!(cx.debug_bounds("catalog-empty").is_none());
    assert!(cx.debug_bounds("catalog-create").is_none());
    assert_eq!(cx.debug_bounds("catalog-rows").is_some(), populated);
}

#[gpui::test]
fn catalog_loading_is_not_empty(cx: &mut TestAppContext) {
    catalog_state_fixture(cx, Catalog::Loading, false);
}

#[gpui::test]
fn catalog_unsupported_empty_offers_upgrade_not_creation(cx: &mut TestAppContext) {
    catalog_state_fixture(cx, Catalog::Unsupported, false);
}

#[gpui::test]
fn catalog_unsupported_populated_offers_upgrade_not_creation(cx: &mut TestAppContext) {
    catalog_state_fixture(cx, Catalog::Unsupported, true);
}

#[gpui::test]
fn refreshed_target_invalidates_catalog(cx: &mut TestAppContext) {
    let place = Place {
        machine: "old".into(),
        client: Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test"),
        local: true,
    };
    let (view, cx) = fixture(cx, place.clone());
    view.update(cx, |this, cx| {
        this.cancel(cx);
        this.projects = vec![serde_json::from_str(PROJECT).unwrap()];
        let generation = this.generation;
        let mut replacement = place;
        replacement.machine = "new".into();
        this.refresh_places(vec![replacement], cx);
        assert_eq!(this.projects.len(), 0);
        assert!(this.generation > generation);
        assert!(this.catalog == Catalog::Loading);
    });
}

#[gpui::test]
fn first_reachable_place_loads_catalog(cx: &mut TestAppContext) {
    let view = cx.new(|cx| ProjectManager::new(Vec::new(), cx));
    view.update(cx, |this, cx| {
        this.refresh_places(
            vec![Place {
                machine: "new".into(),
                client: Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test"),
                local: false,
            }],
            cx,
        );
        assert!(this.catalog == Catalog::Loading);
    });
}

#[gpui::test]
fn endpoint_refresh_reloads_but_reordering_does_not(cx: &mut TestAppContext) {
    let place = Place {
        machine: "old".into(),
        client: Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test"),
        local: true,
    };
    let (view, cx) = fixture(cx, place.clone());
    view.update(cx, |this, cx| {
        this.cancel(cx);
        let generation = this.generation;
        this.refresh_places(vec![place.clone()], cx);
        assert_eq!(this.generation, generation);
        let mut replacement = place;
        replacement.client = Client::new(ev_client::Endpoint::Tcp("127.0.0.1:2".into()), "test");
        this.refresh_places(vec![replacement], cx);
        assert!(this.generation > generation);
        assert!(this.catalog == Catalog::Loading);
    });
}
