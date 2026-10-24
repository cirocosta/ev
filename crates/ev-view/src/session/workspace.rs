//! On-demand workspace presentation. Only the server establishes readiness.
use std::{collections::BTreeMap, fmt::Write as _};

use ev_client::Client;
use ev_protocol::{
    AttachRequest, AttachmentOperation, AttachmentPhase, GitSource, WorkspaceInspection,
};
use gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div,
    prelude::*,
};

use crate::{cards::link_button, editor::Editor, routines::input, theme, workbench_store::Store};

pub(super) struct Workspace {
    owner: Option<gpui::WeakEntity<super::SessionView>>,
    client: Client,
    session: String,
    machine: String,
    intent_path: Option<std::path::PathBuf>,
    open: bool,
    busy: bool,
    generation: u64,
    inspection: Option<WorkspaceInspection>,
    sources: Vec<GitSource>,
    selected: Option<GitSource>,
    pending: Option<AttachRequest>,
    destination: Entity<Editor>,
    message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    Inspect,
    Attach(AttachRequest),
    Observe(String),
    Retry(String),
    Cancel(String),
}

impl Workspace {
    pub(super) fn new(
        owner: Option<gpui::WeakEntity<super::SessionView>>,
        client: Client,
        session: String,
        machine: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let intent_path = intent_path(&machine, &session);
        Self {
            owner,
            client,
            session,
            intent_path,
            machine,
            open: false,
            busy: false,
            generation: 0,
            inspection: None,
            sources: Vec::new(),
            selected: None,
            pending: None,
            destination: cx.new(|cx| Editor::new("Root-level name, e.g. api", cx)),
            message: String::new(),
        }
    }

    pub(super) fn refresh_client(&mut self, client: &Client, cx: &mut Context<Self>) {
        self.generation += 1;
        self.client = client.clone();
        self.inspection = None;
        self.sources.clear();
        self.selected = None;
        self.message = "Connection changed. Refresh inspection before any workspace mutation; earlier work may still be running.".into();
        cx.notify();
    }

    fn mutable(&self) -> bool {
        self.inspection
            .as_ref()
            .is_some_and(|i| can_mutate(&self.session, i))
    }

    fn run(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.busy || (!matches!(action, Action::Inspect | Action::Observe(_)) && !self.mutable())
        {
            return;
        }
        if !matches!(action, Action::Inspect | Action::Observe(_)) {
            if let Some(owner) = self.owner.clone() {
                cx.defer(move |cx| {
                    let _ = owner.update(cx, |view, cx| view.workspace_action(action, cx));
                });
            }
            return;
        }
        self.busy = true;
        let (client, session) = (self.client.clone(), self.session.clone());
        let intent_path = self.intent_path.clone();
        let generation = self.generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { execute(&client, &session, intent_path.as_deref(), action) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                if view.generation != generation {
                    cx.notify();
                    return;
                }
                match result {
                    Ok((inspection, sources, pending, notice)) => {
                        view.inspection = Some(inspection);
                        view.sources = sources;
                        view.pending = pending;
                        view.message = notice;
                    }
                    Err(error) => view.message = error.to_string(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn attach(&mut self, cx: &mut Context<Self>) {
        let request = if let Some(request) = self.pending.clone() {
            request
        } else {
            let Some(source) = self.selected.clone() else {
                return;
            };
            AttachRequest {
                operation: ev_client::new_input_id(),
                branch: source.default_branch.clone(),
                source,
                server: self.machine.clone(),
                destination: self.destination.read(cx).text().trim().to_owned(),
            }
        };
        if let Err(error) = request.validate() {
            self.message = error;
            cx.notify();
            return;
        }
        // freeze the entire payload before any request, including failed observations.
        self.pending = Some(request.clone());
        self.run(Action::Attach(request), cx);
    }
}

type InspectionResult = Result<
    (
        WorkspaceInspection,
        Vec<GitSource>,
        Option<AttachRequest>,
        String,
    ),
    ev_client::Error,
>;
fn execute(
    client: &Client,
    session: &str,
    intent_path: Option<&std::path::Path>,
    action: Action,
) -> InspectionResult {
    client.require_git_attachments()?;
    let mut notice = String::new();
    match action {
        Action::Inspect => {}
        Action::Observe(id) => {
            client.volume_operation_get(session, &id)?;
        }
        Action::Attach(request) => {
            let intent = store(intent_path).map_err(ev_client::Error::Invalid)?;
            let first_send = persist_to(&intent, &request).map_err(ev_client::Error::Invalid)?;
            match client.workspace_attach(session, &request) {
                Ok(submitted) => notice = submitted.scheduling_error.unwrap_or_default(),
                Err(error) => {
                    if error.code() == Some("not_controller") {
                        return Err(error);
                    }
                    // only a concrete admission refusal plus an empty authoritative
                    // slot permits correcting a draft. Transport uncertainty keeps it.
                    if first_send
                        && matches!(
                            error,
                            ev_client::Error::Refused {
                                status: 400 | 403 | 409,
                                ..
                            }
                        )
                        && client.workspace_inspect(session)?.operation.is_none()
                    {
                        clear_refused(&intent, &request).map_err(ev_client::Error::Invalid)?;
                        notice = format!(
                            "{error}. Not admitted: choose a refreshed source or another destination; scratch is unchanged."
                        );
                    } else {
                        return Err(ev_client::Error::Invalid(format!(
                            "{error}. Intent retained; refresh or resend the same operation."
                        )));
                    }
                }
            }
        }
        Action::Retry(id) => {
            notice = client
                .volume_operation_retry(session, &id)?
                .scheduling_error
                .unwrap_or_default();
        }
        Action::Cancel(id) => {
            client.volume_operation_cancel(session, &id)?;
        }
    }
    let inspection = client.workspace_inspect(session)?;
    let sources = if can_mutate(session, &inspection) && inspection.operation.is_none() {
        client.git_sources()?
    } else {
        Vec::new()
    };
    let pending = store(intent_path)
        .map_err(ev_client::Error::Invalid)?
        .load()
        .map_err(|e| ev_client::Error::Invalid(e.to_string()))?
        .and_then(|record| record.state);
    Ok::<_, ev_client::Error>((inspection, sources, pending, notice))
}

impl super::SessionView {
    pub(super) fn workspace_action(&mut self, action: Action, cx: &mut Context<Self>) {
        let confirmation = super::composing::Confirm::Workspace(action.clone());
        let claim = match self.takes() {
            Some(who) if self.confirm.as_ref() != Some(&confirmation) => {
                self.confirm = Some(confirmation);
                self.notice = Some(super::steering::has_control(
                    who,
                    "Click the workspace action again to take control and continue.",
                ));
                cx.notify();
                return;
            }
            takes => takes.is_some(),
        };
        self.confirm = None;
        let panel = self.workspace_panel.clone();
        let Some((intent_path, endpoint, generation)) = panel.update(cx, |panel, cx| {
            if panel.busy || !panel.mutable() {
                return None;
            }
            panel.busy = true;
            cx.notify();
            Some((
                panel.intent_path.clone(),
                panel.client.endpoint().clone(),
                panel.generation,
            ))
        }) else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.run(
            claim,
            move |client, session| {
                if client.endpoint() != &endpoint {
                    return Err(ev_client::Error::Invalid(
                        "Connection changed before workspace action; refresh inspection".into(),
                    ));
                }
                let result = execute(client, session, intent_path.as_deref(), action);
                let outcome = result.as_ref().map(|_| ()).map_err(|error| match error {
                    ev_client::Error::Refused { status, code, text } => ev_client::Error::Refused {
                        status: *status,
                        code: code.clone(),
                        text: text.clone(),
                    },
                    _ => ev_client::Error::Invalid(error.to_string()),
                });
                let _ = tx.send(result);
                outcome
            },
            move |view, outcome, cx| {
                let result = rx.try_recv().unwrap_or_else(|_| {
                    Err(ev_client::Error::Invalid(
                        outcome.as_ref().err().map_or_else(
                            || "Workspace action interrupted".into(),
                            ToString::to_string,
                        ),
                    ))
                });
                if let Err(error) = &outcome {
                    view.failed("change workspace", error);
                }
                panel.update(cx, |panel, cx| {
                    panel.busy = false;
                    if panel.generation == generation {
                        match result {
                            Ok((inspection, sources, pending, notice)) => {
                                panel.inspection = Some(inspection);
                                panel.sources = sources;
                                panel.pending = pending;
                                panel.message = notice;
                            }
                            Err(error) => panel.message = error.to_string(),
                        }
                    }
                    cx.notify();
                });
            },
        );
    }
}

fn can_mutate(session: &str, inspection: &WorkspaceInspection) -> bool {
    !inspection.retained && inspection.workspace.owner == session
}

fn can_resume(operation: &AttachmentOperation) -> bool {
    operation.retryable
        || matches!(
            operation.phase,
            AttachmentPhase::Accepted | AttachmentPhase::Provisioning
        )
}

fn operation_label(operation: &AttachmentOperation) -> String {
    match operation.phase {
        AttachmentPhase::Ready => match (&operation.commit, &operation.instance) {
            (Some(commit), Some(instance)) => {
                format!("Ready: commit {commit}, instance {instance}")
            }
            _ => "Invalid ready response: missing commit or instance; refresh / upgrade server"
                .into(),
        },
        AttachmentPhase::Accepted => "Accepted - not ready".into(),
        AttachmentPhase::Provisioning => "Provisioning - not ready".into(),
        AttachmentPhase::CancelRequested => {
            "Cancel requested - reconciliation pending, not ready".into()
        }
        AttachmentPhase::Canceled => "Canceled - data retained; slot remains occupied".into(),
        AttachmentPhase::Failed => format!(
            "Failed - not ready; slot remains occupied. {}",
            operation.error.as_deref().unwrap_or_default()
        ),
    }
}

fn intent_path(machine: &str, session: &str) -> Option<std::path::PathBuf> {
    let key: String = format!("{machine}\0{session}")
        .bytes()
        .fold(String::new(), |mut key, b| {
            let _ = write!(key, "{b:02x}");
            key
        });
    Some(crate::record::path("view-attachments")?.join(key))
}
fn store(path: Option<&std::path::Path>) -> Result<Store<Option<AttachRequest>>, String> {
    Store::open(path.ok_or("viewer state directory unavailable")?.to_owned())
        .map_err(|e| e.to_string())
}
fn persist_to(
    store: &Store<Option<AttachRequest>>,
    request: &AttachRequest,
) -> Result<bool, String> {
    if !store.primary() {
        return Err("Another viewer is writing this intent; refresh there before retrying".into());
    }
    if let Some(old) = store
        .load()
        .map_err(|e| e.to_string())?
        .and_then(|r| r.state)
    {
        if old != *request {
            return Err("A saved attachment intent already exists. Refresh and resend its original identity and payload.".into());
        }
        return Ok(false);
    }
    store
        .save(Some(request.clone()), BTreeMap::new())
        .map_err(|e| e.to_string())?;
    store.flush().map_err(|e| e.to_string())?;
    Ok(true)
}

fn clear_refused(
    store: &Store<Option<AttachRequest>>,
    request: &AttachRequest,
) -> Result<(), String> {
    if !store.primary()
        || store
            .load()
            .map_err(|e| e.to_string())?
            .and_then(|r| r.state)
            .as_ref()
            != Some(request)
    {
        return Err(
            "Saved intent changed or another viewer owns it; refresh before correcting".into(),
        );
    }
    store
        .save(None, BTreeMap::new())
        .map_err(|e| e.to_string())?;
    store.flush().map_err(|e| e.to_string())
}

impl Render for Workspace {
    // declarative controls mirror the single server-owned slot.
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut panel = div()
            .id("session-workspace")
            .max_h(gpui::px(240.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px_4()
            .py_2()
            .gap_1()
            .text_xs()
            .text_color(theme::muted())
            .child(
                link_button("workspace-toggle")
                    .child(if self.open {
                        "Workspace (hide)"
                    } else {
                        "Workspace - root, Git attachment and retained ownership"
                    })
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.open = !v.open;
                        if v.open {
                            v.run(Action::Inspect, cx);
                        }
                        cx.notify();
                    })),
            );
        if !self.open {
            return panel;
        }
        panel = panel.child(format!("Executing server: {}. Closing retains scratch, Git data and ownership. Root cwd never changes.", self.machine));
        panel = panel.child(
            link_button("workspace-refresh")
                .child(if self.busy {
                    "Working..."
                } else {
                    "Refresh inspection"
                })
                .on_click(cx.listener(|v, _, _, cx| v.run(Action::Inspect, cx))),
        );
        if let Some(i) = &self.inspection {
            panel = panel.child(format!(
                "Root: {} | workspace: {} | owner: {} | retained: {}",
                i.workspace.root, i.workspace.id, i.workspace.owner, i.retained
            ));
            if !self.mutable() {
                panel = panel.child(
                    "Inspection only: open the live owner session to attach, retry or cancel.",
                );
            }
            if let Some(op) = &i.operation {
                panel = panel.child(format!(
                    "{} | operation: {} | source: {} r{} | branch: {} | destination: {}",
                    operation_label(op),
                    op.request.operation,
                    op.request.source.id,
                    op.request.source.revision,
                    op.request.branch,
                    op.request.destination
                ));
                if op.reconciliation_required {
                    panel = panel.child(
                        "Reconciliation required. Retained allocation evidence is not readiness.",
                    );
                }
                let id = op.request.operation.clone();
                panel = panel.child(
                    link_button("workspace-observe")
                        .child("Observe operation")
                        .on_click(
                            cx.listener(move |v, _, _, cx| v.run(Action::Observe(id.clone()), cx)),
                        ),
                );
                if self.mutable() {
                    if can_resume(op) {
                        let id = op.request.operation.clone();
                        panel = panel.child(
                            link_button("workspace-retry")
                                .child("Retry same operation")
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.run(Action::Retry(id.clone()), cx);
                                })),
                        );
                    }
                    if !matches!(op.phase, AttachmentPhase::Ready | AttachmentPhase::Canceled) {
                        let id = op.request.operation.clone();
                        panel = panel.child(
                            link_button("workspace-cancel")
                                .child("Cancel provisioning (retain data)")
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.run(Action::Cancel(id.clone()), cx);
                                })),
                        );
                    }
                }
            } else {
                panel = panel.child("No Git attachment. Scratch work remains available.");
                if self.mutable() {
                    if let Some(request) = &self.pending {
                        panel = panel.child(format!(
                            "Saved intent {}: {} r{}, {}, {}. A lost response is not failure.",
                            request.operation,
                            request.source.id,
                            request.source.revision,
                            request.branch,
                            request.destination
                        ));
                    } else {
                        for source in self.sources.clone() {
                            let label = format!(
                                "{} | {} r{} | {} | branch {}",
                                source.alias,
                                source.id,
                                source.revision,
                                source.endpoint,
                                source.default_branch
                            );
                            panel = panel.child(
                                link_button(gpui::ElementId::Name(
                                    format!("source-{}", source.id).into(),
                                ))
                                .child(label)
                                .on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        v.selected = Some(source.clone());
                                        cx.notify();
                                    },
                                )),
                            );
                        }
                        if let Some(source) = &self.selected {
                            panel = panel.child(format!(
                                "Selected: {} ({}) - isolated writable checkout",
                                source.alias, source.id
                            ));
                        }
                        panel = panel.child(input(&self.destination, 28.));
                    }
                    panel = panel.child(
                        link_button("workspace-attach")
                            .child("Attach / resend saved intent")
                            .on_click(cx.listener(|v, _, _, cx| v.attach(cx))),
                    );
                }
            }
            if let Some(allocation) = &i.allocation {
                panel = panel.child(format!("Retained allocation evidence: {allocation}"));
            }
        }
        panel = panel.child(
            link_button("workspace-guide")
                .child("Git source CLI instructions")
                .on_click(|_, _, cx| {
                    cx.open_url(
                        "https://github.com/cirocosta/ev/blob/main/docs/owned-workspaces.md",
                    );
                }),
        );
        panel.child(self.message.clone()).child("Configure sources on the executing server with ev git-sources --help. See docs/owned-workspaces.md; no arbitrary URL or replacement is supported.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn closed_panel_is_idle_and_mutations_require_fresh_owner_inspection(
        cx: &mut gpui::TestAppContext,
    ) {
        let client = Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test");
        let (view, cx) = cx.add_window_view(|_, cx| {
            Workspace::new(None, client.clone(), "owner".into(), "local".into(), cx)
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
        });
        view.update(cx, |view, cx| {
            assert!(!view.open && !view.busy);
            assert!(view.inspection.is_none());
            for action in [
                Action::Attach(request()),
                Action::Retry("op".into()),
                Action::Cancel("op".into()),
            ] {
                view.run(action, cx);
                assert!(!view.busy);
            }
            view.refresh_client(&client, cx);
            assert!(!view.mutable());
            assert!(view.message.contains("earlier work may still be running"));
        });
    }

    #[test]
    fn inherited_and_retained_workspaces_are_inspection_only() {
        let mut i = WorkspaceInspection {
            workspace: ev_protocol::OwnedWorkspace {
                id: "w".into(),
                owner: "owner".into(),
                root: "/root".into(),
                device: 1,
                inode: 2,
            },
            retained: false,
            operation: None,
            allocation: None,
        };
        assert!(can_mutate("owner", &i));
        assert!(!can_mutate("child", &i));
        i.retained = true;
        assert!(!can_mutate("owner", &i));
    }
    #[test]
    fn pending_and_storage_evidence_never_imply_ready() {
        let request = request();
        let mut op = AttachmentOperation {
            request,
            phase: AttachmentPhase::Accepted,
            binding: None,
            commit: Some("pinned".into()),
            instance: Some("partial".into()),
            error: None,
            retryable: false,
            reconciliation_required: false,
        };
        for phase in [
            AttachmentPhase::Accepted,
            AttachmentPhase::Provisioning,
            AttachmentPhase::Failed,
            AttachmentPhase::CancelRequested,
        ] {
            op.phase = phase;
            assert!(operation_label(&op).contains("not ready"));
        }
        op.phase = AttachmentPhase::Provisioning;
        assert!(!op.retryable);
        assert!(
            can_resume(&op),
            "interrupted provisioning needs explicit same-ID resume"
        );
        op.phase = AttachmentPhase::Ready;
        assert!(!can_resume(&op));
        assert!(operation_label(&op).contains("Ready: commit pinned"));
        op.instance = None;
        assert!(operation_label(&op).starts_with("Invalid ready response"));
    }
    pub(super) fn request() -> AttachRequest {
        AttachRequest {
            operation: "stable".into(),
            source: GitSource {
                id: "s".into(),
                revision: 1,
                alias: "a".into(),
                endpoint: "https://example.com/repo".into(),
                default_branch: "main".into(),
            },
            server: "local".into(),
            branch: "main".into(),
            destination: "api".into(),
        }
    }

    #[test]
    fn durable_intent_preserves_id_and_snapshot_and_rejects_changes() {
        let path =
            std::env::temp_dir().join(format!("ev-view-intent-{}", ev_client::new_input_id()));
        let store = Store::open(path.clone()).unwrap();
        let request = request();
        assert!(persist_to(&store, &request).unwrap());
        assert_eq!(store.load().unwrap().unwrap().state, Some(request.clone()));
        assert!(!persist_to(&store, &request).unwrap());
        let mut changed = request.clone();
        changed.source.revision += 1;
        assert!(persist_to(&store, &changed).is_err());
        changed = request.clone();
        changed.operation = "new-identity".into();
        assert!(persist_to(&store, &changed).is_err());
        let reader = Store::open(path.clone()).unwrap();
        assert!(!reader.primary());
        assert!(persist_to(&reader, &request).is_err());
        assert_eq!(reader.load().unwrap().unwrap().state, Some(request));
        drop(reader);
        drop(store);
        // the retained file can be read independently after the owner releases it.
        let reader = Store::<Option<AttachRequest>>::open(path.clone()).unwrap();
        assert_eq!(
            reader.load().unwrap().unwrap().state.unwrap().operation,
            "stable"
        );
        drop(reader);
        std::fs::remove_dir_all(path).unwrap();
    }
}

#[cfg(test)]
mod http_tests;
