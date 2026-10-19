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
    running: bool,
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
        self.start_project_settings(key, machine, cwd, None, window, cx);
    }

    fn start_project_settings(
        &mut self,
        key: &str,
        machine: Option<&str>,
        cwd: String,
        settings: Option<ev_protocol::Settings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(placement) = self.placements.projects.get(key) else {
            if let Some(machine) = machine {
                self.new_session(machine.to_string(), cwd, window, cx);
            }
            return;
        };
        let choice = machine.filter(|m| !m.is_empty()).map_or_else(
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
        if self.project_preparing.is_some()
            || self.project_attempt.as_ref().is_some_and(|a| a.running)
        {
            self.notice =
                Some("A project attempt is running; cancel it before starting another".into());
            cx.notify();
            return;
        }
        let Some(client) = self.client(&choice.machine) else {
            return;
        };
        // resolve defaults off the terminal owner and retain them before POST.
        let machine = choice.machine;
        let label = format!("{}: {} on {}", target.alias, target.repository, machine);
        self.notice = Some(format!("Preparing {label}"));
        self.project_preparing = Some(cx.spawn_in(window, async move |this, cx| {
            let pinned = client.clone();
            let request = cx
                .background_executor()
                .spawn(async move { pinned.project_request(&target) })
                .await;
            let _ = this.update_in(cx, |root, window, cx| {
                root.project_preparing = None;
                match request {
                    Ok(mut request) => {
                        if let Some(settings) = settings {
                            if !settings.model.is_empty() {
                                request.settings.model = settings.model;
                            }
                            if !settings.effort.is_empty() {
                                request.settings.effort = settings.effort;
                            }
                            if !settings.permissions.is_empty() {
                                request.settings.permissions = settings.permissions;
                            }
                        }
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let all = self
            .machines
            .as_ref()
            .map(|m| super::entries(m))
            .unwrap_or_default();
        let keys = super::Keys::new(&all);
        let source = all
            .iter()
            .find(|(m, s)| *m == request.machine && s.cwd == request.request.cwd);
        let managed = source.is_some_and(|(_, s)| s.workspace.is_some());
        let managed = managed || request.repository.is_some();
        let key = request
            .repository
            .or_else(|| source.map(|(_, s)| keys.of(s)));
        if managed
            && key
                .as_ref()
                .is_none_or(|key| !self.placements.projects.contains_key(key))
        {
            self.notice = Some(
                "Managed project unavailable; refresh catalog or upgrade server (no cwd fallback)"
                    .into(),
            );
            cx.notify();
            return;
        }
        if let Some(key) = key
            && (managed
                || self
                    .placements
                    .projects
                    .get(&key)
                    .is_some_and(|p| p.choices.iter().any(|c| c.project.is_some())))
        {
            let settings = ev_protocol::Settings {
                model: request.request.model,
                effort: request.request.effort,
                permissions: request.request.permissions,
            };
            self.start_project_settings(
                &key,
                Some(&request.machine),
                request.request.cwd,
                Some(settings),
                window,
                cx,
            );
            return;
        }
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
                    client.create_project(&request, |frame| {
                        if cancel.load(Ordering::Relaxed) {
                            return ControlFlow::Break(());
                        }
                        if frame.kind == "progress" {
                            let _ = tx.try_send(frame.message.clone());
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
                        let binding = format!(
                            "Ready {label}: {} (branch {}, commit {})",
                            info.cwd,
                            info.workspace
                                .as_ref()
                                .and_then(|w| w["branch"].as_str())
                                .unwrap_or(""),
                            info.provisioning
                                .as_ref()
                                .and_then(|p| p["commit"].as_str())
                                .unwrap_or("")
                        );
                        root.select(machine, info.id, client, cx);
                        root.notice = Some(binding);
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
