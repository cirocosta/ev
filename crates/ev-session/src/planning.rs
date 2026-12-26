//! Plan mode selection, saved proposals, and their same-session handoff.

use crate::input::{Admission, check_incarnation, recorded};
use crate::journal::AppendClass;
use crate::{
    Arc, AtomicBool, Inner, Input, Ordering, Result, Session, SessionError, check_loaded, json,
    lock, text,
};
use ev_protocol::model::{ToolCall, ToolSpec};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Present {}

pub(crate) fn spec() -> ToolSpec {
    ToolSpec {
        name: "present_plan".into(),
        description: "Present the session's saved Plan draft as ready for the user to review. Call only after resolving material decisions and saving a complete proposal. This does not approve or implement it. Direct-only; no arguments.".into(),
        parameters: json!({"type":"object","properties":{},"additionalProperties":false}),
    }
}

impl Session {
    /// Set Plan mode without starting a turn.
    /// If a turn is active, the change takes effect when it ends.
    pub fn planning(&self, client: &str, enabled: bool) -> Result<()> {
        self.planning_receipt(client, enabled, None).map(drop)
    }

    /// Select Plan mode and return the journal sequence and lineage.
    pub fn planning_receipt(
        &self,
        client: &str,
        enabled: bool,
        expected: Option<&str>,
    ) -> Result<(u64, String)> {
        if let Some(expected) = expected {
            self.check_incarnation(expected)?;
        }
        // the mode only shapes the first turn, which waits for the sources.
        let preparing =
            |owner: &Inner| owner.state.prepares_sources() && owner.state.workspace_pending();
        if !preparing(&lock(&self.inner)) {
            self.verify_workspace()?;
        }
        let mut owner = lock(&self.inner);
        check_incarnation(&owner, expected, "session_incarnation_mismatch")?;
        self.action(&owner, client)?;
        check_loaded(&owner)?;
        if let Some(why) = owner.state.view.planning_selection_blocker() {
            return Err(SessionError::conflict(why));
        }
        // An accepted implementation must open before a mode change can affect it.
        if owner
            .state
            .queue()
            .iter()
            .any(|input| input.implementation.is_some())
        {
            return Err(SessionError::conflict(
                "wait for the accepted implementation to start",
            ));
        }
        if owner.saving && !preparing(&owner) {
            return Err(SessionError::conflict(
                "wait for the file save before changing Plan mode",
            ));
        }
        if owner.state.view.planning_selected() == enabled {
            return Ok((owner.state.last_seq, owner.journal.lineage.clone()));
        }
        self.append(
            &mut owner,
            "planning",
            "planning",
            json!({"enabled":enabled,"client":client}),
            AppendClass::Normal,
        )?;
        Ok((owner.state.last_seq, owner.journal.lineage.clone()))
    }

    pub(crate) fn native_planning(&self, session: &serde_json::Value) -> bool {
        if session["pod"].is_object() {
            return false;
        }
        if self.config.runtime.is_some() {
            return true;
        }
        let provider = text(&session["settings"], "provider");
        self.config
            .provider
            .store()
            .connection(if provider.is_empty() {
                "codex"
            } else {
                provider
            })
            .is_ok_and(|connection| connection.adapter != "claude")
    }

    fn presentation_ready(owner: &Inner, turn: &str, cancel: &AtomicBool) -> Result<()> {
        check_loaded(owner)?;
        if owner.ending()
            || cancel.load(Ordering::Acquire)
            || owner.saving
            || owner.state.turn.as_deref() != Some(turn)
            || !owner.state.queue().is_empty()
            || !owner
                .state
                .view
                .planning
                .as_ref()
                .is_some_and(|p| p.enabled)
            || owner.state.has_pod()
        {
            return Err(SessionError::conflict(
                "present_plan requires the active native planning turn with no pending steering or save",
            ));
        }
        Ok(())
    }

    /// Unlike ordinary tools, final validation and result publication share one owner lock.
    pub(crate) fn present_plan(&self, call: &ToolCall, cancel: &AtomicBool) -> Result<()> {
        let initial = (|| {
            if !call.arguments.is_object() {
                return Err(SessionError::invalid(
                    "present_plan requires an empty object",
                ));
            }
            let _: Present = serde_json::from_value(call.arguments.clone())?;
            self.verify_workspace()?;
            let session = lock(&self.inner).state.session.clone();
            if !self.native_planning(&session) {
                return Err(SessionError::conflict(
                    "present_plan is available only in supported native tool loops",
                ));
            }
            let owner = lock(&self.inner);
            let turn = owner.state.turn.clone().unwrap_or_default();
            Self::presentation_ready(&owner, &turn, cancel)?;
            if !owner
                .state
                .open_calls()
                .iter()
                .any(|c| c.id == call.id && c.name == "present_plan")
            {
                return Err(SessionError::conflict(
                    "no matching pending present_plan call",
                ));
            }
            Ok((
                turn,
                text(&owner.state.session, "cwd").to_owned(),
                owner.state.view.planning.as_ref().unwrap().path.clone(),
            ))
        })();
        let (turn, cwd, path) = match initial {
            Ok(initial) => initial,
            Err(error) => return self.record_presentation_failure(call, error),
        };
        // the target guard outlives both the read and the final append.
        let mut appending = false;
        let outcome = self.with_plan_file(&cwd, &path, |file| {
            #[cfg(test)]
            after_read();
            let mut owner = lock(&self.inner);
            let result = match Self::presentation_ready(&owner, &turn, cancel) {
                Ok(()) => ev_tools::ToolResult {
                    text: "The saved plan was presented for review. Plan mode remains on; the user can choose Implement until complete.".into(),
                    facts: Some(ev_protocol::Facts {
                        proposal: Some(ev_protocol::PlanProposal { version: file.version }),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                Err(error) => ev_tools::ToolResult::failure(error),
            };
            appending = true;
            self.finish_thinking_locked(&mut owner, false)?;
            self.append(&mut owner, "message", "message", crate::runtime::tool_message(call, result), AppendClass::Normal)

        });
        match outcome {
            Ok(()) => Ok(()),
            // append errors must never attempt a second result write.
            Err(error) if appending => Err(error),
            Err(error) => self.record_presentation_failure(call, error),
        }
    }

    fn record_presentation_failure(&self, call: &ToolCall, error: SessionError) -> Result<()> {
        self.record(crate::runtime::tool_message(
            call,
            ev_tools::ToolResult::failure(error),
        ))
    }

    fn implementation_ready(
        &self,
        owner: &Inner,
        client: &str,
        input: &Input,
    ) -> Result<(String, String)> {
        self.action(owner, client)?;
        owner
            .state
            .view
            .planning_switch_ready()
            .map_err(SessionError::conflict)?;
        if owner.saving || owner.state.has_pod() {
            return Err(SessionError::conflict(
                "wait for file saves; implementation requires native file access",
            ));
        }
        let intent = input
            .implementation
            .as_ref()
            .expect("typed implementation input");
        let planning = owner
            .state
            .view
            .planning
            .as_ref()
            .filter(|p| p.enabled)
            .ok_or_else(|| SessionError::conflict("Plan mode is not enabled"))?;
        if planning
            .proposal
            .as_ref()
            .is_none_or(|p| p.version != intent.version)
        {
            return Err(SessionError::conflict(
                "plan is not ready at that saved revision; review and present it again",
            ));
        }
        if intent.goal
            && owner
                .state
                .view
                .goal
                .as_ref()
                .is_some_and(|g| g.status == ev_protocol::GOAL_PAUSED)
        {
            return Err(SessionError::conflict(
                "clear the paused goal before goal-backed implementation",
            ));
        }
        Ok((
            text(&owner.state.session, "cwd").to_owned(),
            planning.path.clone(),
        ))
    }

    pub(crate) fn implement_plan(
        self: &Arc<Self>,
        client: &str,
        input: &Input,
        expected_incarnation: Option<&str>,
    ) -> Result<Admission> {
        let outcome: Result<Admission> = (|| {
            let (cwd, path) = {
                let mut owner = lock(&self.inner);
                if let Some(receipt) = recorded(&owner, input, expected_incarnation, None)? {
                    return Ok(receipt);
                }
                self.action(&owner, client)?;
                if owner.broken.is_some() {
                    self.repair_storage(&mut owner)?;
                }
                if let Some(receipt) = recorded(&owner, input, expected_incarnation, None)? {
                    return Ok(receipt);
                }
                self.implementation_ready(&owner, client, input)?
            };
            let receipt = self.with_plan_file(&cwd, &path, |file| {
                #[cfg(test)]
                after_read();
                let mut owner = lock(&self.inner);
                if let Some(receipt) = recorded(&owner, input, expected_incarnation, None)? {
                    return Ok(receipt);
                }
                self.implementation_ready(&owner, client, input)?;
                let intent = input.implementation.as_ref().unwrap();
                if intent.goal && !self.supports_goals(&owner) {
                    return Err(SessionError::conflict(crate::goals::UNSUPPORTED));
                }
                if file.version != intent.version || file.content != intent.content {
                    return Err(SessionError::conflict(
                        "saved plan changed; reload, review and present it again",
                    ));
                }
                self.append(
                    &mut owner,
                    "input",
                    "input",
                    json!(input),
                    AppendClass::Normal,
                )?;
                self.changed.notify_all();
                Ok(Admission::latest(&owner))
            })?;
            self.start_turn();
            Ok(receipt)
        })();
        if let Err(error) = outcome {
            // include admission, repair and read errors: none resolves an uncertain append.
            let owner = lock(&self.inner);
            if let Some(receipt) = recorded(&owner, input, expected_incarnation, None)? {
                return Ok(receipt);
            }
            if owner.broken.is_some() || owner.journal.pending() {
                return Err(SessionError::unavailable(format!(
                    "implementation outcome is unresolved; retry the exact input after storage settles: {error}"
                )));
            }
            if error.code == crate::ErrorCode::NotFound {
                return Err(SessionError::conflict(
                    "saved plan is missing; recreate, review and present it again",
                ));
            }
            return Err(error);
        }
        outcome
    }

    pub(crate) fn submit_plan_feedback(
        self: &Arc<Self>,
        client: &str,
        input: &Input,
        revision: &str,
        expected_incarnation: Option<&str>,
    ) -> Result<Admission> {
        let outcome: Result<Admission> = (|| {
            let (cwd, path) = {
                let mut owner = lock(&self.inner);
                if let Some(receipt) = recorded(&owner, input, expected_incarnation, None)? {
                    return Ok(receipt);
                }
                self.action(&owner, client)?;
                if owner.broken.is_some() {
                    self.repair_storage(&mut owner)?;
                }
                if let Some(receipt) = recorded(&owner, input, expected_incarnation, None)? {
                    return Ok(receipt);
                }
                let path = feedback_path(&owner, revision)?;
                (
                    text(&owner.state.session, "cwd").to_owned(),
                    path.to_owned(),
                )
            };
            let receipt = self.with_plan_file(&cwd, &path, |file| {
                let mut owner = lock(&self.inner);
                if let Some(receipt) = recorded(&owner, input, expected_incarnation, None)? {
                    return Ok(receipt);
                }
                self.action(&owner, client)?;
                if feedback_path(&owner, revision)? != path || file.version != revision {
                    return Err(stale_feedback());
                }
                self.append(
                    &mut owner,
                    "input",
                    "input",
                    json!(input),
                    AppendClass::Normal,
                )?;
                self.changed.notify_all();
                Ok(Admission::latest(&owner))
            })?;
            self.start_turn();
            Ok(receipt)
        })();
        if let Err(error) = outcome {
            let owner = lock(&self.inner);
            if let Some(receipt) = recorded(&owner, input, expected_incarnation, None)? {
                return Ok(receipt);
            }
            if owner.broken.is_some() || owner.journal.pending() {
                return Err(SessionError::unavailable(format!(
                    "plan feedback outcome is unresolved; retry the exact input after storage settles: {error}"
                )));
            }
            if error.code == crate::ErrorCode::NotFound {
                return Err(stale_feedback());
            }
            return Err(error);
        }
        outcome
    }
}

fn feedback_path<'a>(owner: &'a Inner, revision: &str) -> Result<&'a str> {
    if owner.saving
        || owner.state.has_pod()
        || owner.state.turn.is_some()
        || !owner.state.queue().is_empty()
    {
        return Err(stale_feedback());
    }
    owner
        .state
        .view
        .planning
        .as_ref()
        .filter(|p| {
            p.enabled
                && p.proposal
                    .as_ref()
                    .is_some_and(|saved| saved.version == revision)
        })
        .map(|p| p.path.as_str())
        .ok_or_else(stale_feedback)
}

fn stale_feedback() -> SessionError {
    SessionError::conflict(
        "the reviewed plan changed or is no longer ready; review the current plan before commenting",
    )
}

#[cfg(test)]
thread_local! {
    static AFTER_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
fn after_read() {
    AFTER_READ.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Manager, new_id};

    struct Fixture {
        root: std::path::PathBuf,
        manager: Manager,
        session: Arc<Session>,
        path: String,
    }
    impl Fixture {
        fn new() -> Self {
            Self::with_runtime(None)
        }
        fn with_runtime(runtime: Option<Arc<dyn crate::RuntimeFactory>>) -> Self {
            let root = std::env::temp_dir().join(format!("ev-planning-{}", new_id()));
            std::fs::create_dir_all(root.join(".ev.local/plans")).unwrap();
            let mut config = Config::new(root.join("sessions"));
            config.config_directory = root.join("home");
            config.user_home = root.clone();
            config.runtime = runtime;
            config.provider = Arc::new(ev_provider::Factory {
                home: config.config_directory.clone(),
                codex_home: root.join("codex"),
                environment: std::collections::BTreeMap::new(),
                version: "test".into(),
            });
            let manager = Manager::open(config).unwrap();
            let id = new_id();
            let session = manager
                .create_raw(
                    json!({"id":id,"cwd":root,"settings":{"provider":"codex","permissions":"ask"}}),
                    Vec::new(),
                )
                .unwrap();
            let path = format!(".ev.local/plans/{id}.md");
            std::fs::write(root.join(&path), "# Plan\nImplement the bounded change.").unwrap();
            session.planning("human", true).unwrap();
            Self {
                root,
                manager,
                session,
                path,
            }
        }
        fn append(&self, kind: &str, payload: &str, value: serde_json::Value) {
            self.session
                .append(
                    &mut lock(&self.session.inner),
                    kind,
                    payload,
                    value,
                    AppendClass::Normal,
                )
                .unwrap();
        }
        fn call(&self, args: serde_json::Value) -> ToolCall {
            self.append("turn.start", "turn_start", json!({"id":"planning"}));
            self.session.record(json!({"role":"assistant","tool_calls":[{"id":"present","name":"present_plan","arguments":args}]})).unwrap();
            ToolCall {
                id: "present".into(),
                name: "present_plan".into(),
                arguments: args,
            }
        }
        fn present(&self) {
            let call = self.call(json!({}));
            self.session
                .present_plan(&call, &AtomicBool::new(false))
                .unwrap();
            assert!(
                lock(&self.session.inner)
                    .state
                    .view
                    .planning
                    .as_ref()
                    .unwrap()
                    .proposal
                    .is_some()
            );
            self.append(
                "turn.end",
                "turn_end",
                json!({"id":"planning","status":"done"}),
            );
        }
        fn input(&self) -> Input {
            let file = self.session.read_file(&self.path).unwrap().0;
            Input {
                id: new_id(),
                text: ev_protocol::IMPLEMENT_PLAN_TEXT.into(),
                mode: "steer".into(),
                implementation: Some(ev_protocol::PlanImplementation {
                    goal: true,
                    version: text(&file, "version").into(),
                    content: text(&file, "content").into(),
                }),
                ..Default::default()
            }
        }
        fn hold_dispatch(&self) {
            lock(&self.session.inner).cancel = Some(Arc::new(AtomicBool::new(false)));
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            lock(&self.session.inner).cancel = None;
            self.manager.shutdown().unwrap();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn plan_handoffs_return_the_original_input_receipt() {
        for implementation in [false, true] {
            let f = Fixture::new();
            f.present();
            f.hold_dispatch();
            let mut input = f.input();
            if !implementation {
                let revision = input.implementation.take().unwrap().version;
                input.text = "revise".into();
                input.mode = "queue".into();
                input.plan_revision = Some(revision.into());
            }
            let incarnation = lock(&f.session.inner)
                .state
                .view
                .session
                .incarnation
                .clone()
                .unwrap();
            let first = f
                .session
                .submit_receipt("human", input.clone(), Some(incarnation.as_str()))
                .unwrap()
                .unwrap();
            let event = f
                .session
                .events()
                .into_iter()
                .find(|event| event["seq"] == first.seq)
                .unwrap();
            assert_eq!(event["input"]["id"], input.id);
            std::fs::remove_file(f.root.join(&f.path)).unwrap();
            assert_eq!(
                f.session
                    .submit_receipt("human", input.clone(), Some(incarnation.as_str()))
                    .unwrap(),
                Some(first)
            );
            let error = f
                .session
                .submit_receipt("human", input, Some("wrong"))
                .unwrap_err();
            assert_eq!(error.reason, Some("input_incarnation_mismatch"));
        }
    }

    #[test]
    fn planning_switch_during_turn_keeps_presentation_until_end() {
        let f = Fixture::new();
        let call = f.call(json!({}));
        f.session.planning("human", false).unwrap();
        f.session
            .present_plan(&call, &AtomicBool::new(false))
            .unwrap();
        {
            let owner = lock(&f.session.inner);
            let plan = owner.state.view.planning.as_ref().unwrap();
            assert!(plan.enabled && plan.proposal.is_some());
        }
        f.append(
            "turn.end",
            "turn_end",
            json!({"id":"planning","status":"done"}),
        );
        let owner = lock(&f.session.inner);
        let plan = owner.state.view.planning.as_ref().unwrap();
        assert!(!plan.enabled && plan.proposal.is_none());
        assert!(owner.state.turn.is_none());
    }

    #[test]
    fn a_pending_plan_entry_excludes_goal_admission_and_survives_an_interrupted_turn() {
        let f = Fixture::new();
        f.session.planning("human", false).unwrap();
        let goal = new_id();
        f.append(
            "goal",
            "goal",
            json!({"action":"set","id":goal,"objective":"existing goal"}),
        );
        f.append("goal", "goal", json!({"action":"pause","id":goal}));
        f.append("turn.start", "turn_start", json!({"id":"running"}));
        f.session.planning("human", true).unwrap();
        let error = f
            .session
            .goal(
                "human",
                json!({"action":"set","id":new_id(),"objective":"new goal"}),
            )
            .unwrap_err();
        assert_eq!(error.message, "leave planning mode before starting a goal");
        assert_eq!(
            f.session
                .goal("human", json!({"action":"resume"}))
                .unwrap_err()
                .message,
            error.message
        );
        f.append(
            "turn.end",
            "turn_end",
            json!({"id":"running","status":ev_protocol::TURN_INTERRUPTED}),
        );
        let owner = lock(&f.session.inner);
        assert!(owner.state.view.planning_enabled());
        assert_eq!(owner.state.view.planning_pending, None);
        assert!(owner.state.turn.is_none());
        assert_eq!(owner.state.queue(), &[]);
        assert_eq!(owner.state.view.goal.as_ref().unwrap().status, "paused");
    }

    #[test]
    fn plan_feedback_retries_exactly_but_cannot_follow_a_replaced_proposal() {
        let f = Fixture::new();
        f.present();
        f.hold_dispatch();
        let revision = f.input().implementation.unwrap().version;
        let feedback = Input {
            id: new_id(),
            text: "Revise the final section".into(),
            mode: "queue".into(),
            plan_revision: Some(revision.into()),
            ..Default::default()
        };
        let wrong = Input {
            plan_revision: Some("not-presented".into()),
            ..feedback.clone()
        };
        let before = lock(&f.session.inner).journal.len();
        assert!(f.session.submit("ios", wrong).is_err());

        assert_eq!(lock(&f.session.inner).journal.len(), before);

        lock(&f.session.inner).saving = true;
        assert!(f.session.submit("ios", feedback.clone()).is_err());
        lock(&f.session.inner).saving = false;
        f.session.submit("ios", feedback.clone()).unwrap();
        let after = lock(&f.session.inner).journal.len();
        f.session.submit("ios", feedback.clone()).unwrap();
        let stale = Input {
            id: new_id(),
            ..feedback.clone()
        };
        assert!(f.session.submit("ios", stale).is_err());
        let changed = Input {
            plan_revision: Some("different".into()),
            ..feedback
        };
        assert!(f.session.submit("ios", changed).is_err());
        assert_eq!(lock(&f.session.inner).journal.len(), after);
    }

    #[test]
    fn plan_feedback_refuses_a_direct_file_edit_before_admission() {
        let f = Fixture::new();
        f.present();
        let revision = f.input().implementation.unwrap().version;
        std::fs::write(f.root.join(&f.path), "# Replaced by another editor").unwrap();
        let before = lock(&f.session.inner).journal.len();
        let err = f
            .session
            .submit(
                "ios",
                Input {
                    id: new_id(),
                    text: "Revise the final section".into(),
                    mode: "queue".into(),
                    plan_revision: Some(revision.into()),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert_eq!(err.code, crate::ErrorCode::Conflict);
        assert_eq!(lock(&f.session.inner).journal.len(), before);
    }

    #[test]
    fn planning_handoff_without_goal_is_retryable() {
        for omitted in [false, true] {
            let f = Fixture::new();
            f.present();
            f.hold_dispatch();
            let mut value = json!(f.input());
            value["implementation"]["goal"] = json!(false);
            if omitted {
                value["implementation"]
                    .as_object_mut()
                    .unwrap()
                    .remove("goal");
            }
            let input: Input = serde_json::from_value(value).unwrap();
            let before = lock(&f.session.inner).state.last_seq;
            f.session.submit("human", input.clone()).unwrap();
            assert_eq!(lock(&f.session.inner).state.last_seq, before + 1);
            let blocked = f.session.planning("human", true).unwrap_err();
            assert_eq!(
                blocked.message,
                "wait for the accepted implementation to start"
            );
            assert!(!lock(&f.session.inner).state.view.planning_selected());
            std::fs::remove_file(f.root.join(&f.path)).unwrap();
            f.session.submit("other-controller", input).unwrap();
            assert!(lock(&f.session.inner).state.view.goal.is_none());
        }
    }

    #[test]
    fn planning_pending_legacy_input_repairs_before_new_admission_policy() {
        for omitted in [false, true] {
            let f = Fixture::new();
            f.present();
            let mut value = json!(f.input());
            value["implementation"]["goal"] = json!(false);
            if omitted {
                value["implementation"]
                    .as_object_mut()
                    .unwrap()
                    .remove("goal");
            }
            let input: Input = serde_json::from_value(value.clone()).unwrap();
            let before = lock(&f.session.inner).state.last_seq;
            {
                let mut owner = lock(&f.session.inner);
                owner.journal.fail_next_sync();
                // the undispatched legacy input and its discard repair as one group.
                assert!(
                    f.session
                        .append_group(
                            &mut owner,
                            vec![
                                ("input", "input", value),
                                (
                                    "discard",
                                    "discard",
                                    json!({"input":input.id,"reason":"not dispatched"})
                                ),
                            ],
                            AppendClass::Normal
                        )
                        .is_err()
                );
                assert!(owner.journal.pending());
                assert!(!owner.state.view.seen(&input.id));
            }
            std::fs::remove_file(f.root.join(&f.path)).unwrap();
            f.session.submit("human", input.clone()).unwrap();
            let owner = lock(&f.session.inner);
            assert_eq!(owner.state.last_seq, before + 2);
            assert!(owner.state.view.seen(&input.id));
            assert!(!owner.state.view.planning.as_ref().unwrap().enabled);
            assert!(owner.state.view.goal.is_none());
            assert!(!owner.journal.pending());
        }
    }

    #[test]
    fn planning_presentation_journals_pending_thinking_first() {
        let f = Fixture::new();
        let call = f.call(json!({}));
        let now = std::time::Instant::now();
        f.session.reasoning("first ", now);
        f.session
            .reasoning("second", now + std::time::Duration::from_millis(1));
        let before = lock(&f.session.inner).state.last_seq;
        f.session
            .present_plan(&call, &AtomicBool::new(false))
            .unwrap();
        let events = f.session.events();
        let after = &events[usize::try_from(before).unwrap()..];
        assert_eq!(after.len(), 3);
        assert_eq!(after[0]["thinking"]["delta"], "second");
        assert_eq!(after[1]["thinking"]["op"], "end");
        assert_eq!(after[2]["message"]["role"], "tool");
    }

    #[test]
    fn planning_new_goal_rejects_oversized_objective_before_acceptance() {
        let f = Fixture::new();
        std::fs::write(f.root.join(&f.path), "x".repeat(16 * 1024 + 1)).unwrap();
        f.present();
        let input = f.input();
        let before = lock(&f.session.inner).state.last_seq;
        let error = f.session.submit("human", input).unwrap_err();
        assert_eq!(error.code, crate::ErrorCode::Invalid);
        assert!(error.to_string().contains("16 KiB"));
        let owner = lock(&f.session.inner);
        assert_eq!(owner.state.last_seq, before);
        assert!(owner.state.view.planning.as_ref().unwrap().enabled);
        assert!(owner.state.view.goal.is_none());
    }

    #[test]
    fn planning_goal_handoff_is_atomic_and_retry_preserves_choice_and_snapshot() {
        let f = Fixture::new();
        f.present();
        f.hold_dispatch();
        let mut input = f.input();
        let before = lock(&f.session.inner).state.last_seq;
        f.session.submit("human", input.clone()).unwrap();
        let owner = lock(&f.session.inner);
        assert_eq!(owner.state.last_seq, before + 1);
        assert!(!owner.state.view.planning.as_ref().unwrap().enabled);
        assert_eq!(owner.state.queue(), std::slice::from_ref(&input));
        let goal = owner.state.view.goal.as_ref().unwrap();
        assert_eq!(goal.id, input.id);
        assert_eq!(goal.since, before + 1);
        assert_eq!(goal.token_budget, None);
        assert_eq!(
            goal.objective,
            input.implementation.as_ref().unwrap().content
        );
        drop(owner);
        std::fs::remove_file(f.root.join(&f.path)).unwrap();
        f.session.submit("other-controller", input.clone()).unwrap();
        input.implementation.as_mut().unwrap().goal = false;
        assert_eq!(
            f.session.submit("human", input).unwrap_err().code,
            crate::ErrorCode::Conflict
        );
        assert_eq!(lock(&f.session.inner).state.last_seq, before + 1);
    }

    #[test]
    fn planning_goal_handoff_refuses_unsupported_provider_and_paused_goal_without_mutation() {
        for paused in [false, true] {
            let f = Fixture::new();
            f.present();
            f.hold_dispatch();
            if paused {
                f.append(
                    "goal",
                    "goal",
                    json!({"id":"existing","action":"set","objective":"keep this"}),
                );
                f.append("goal", "goal", json!({"id":"existing","action":"pause"}));
            } else {
                f.append("settings", "settings", json!({"provider":"claude"}));
            }
            let mut input = f.input();
            input.implementation.as_mut().unwrap().goal = true;
            let before = lock(&f.session.inner).state.last_seq;
            let error = f.session.submit("human", input.clone()).unwrap_err();
            assert_eq!(error.code, crate::ErrorCode::Conflict);
            assert!(error.to_string().contains(if paused {
                "clear the paused goal"
            } else {
                "does not carry ev goal tools"
            }));
            assert_eq!(lock(&f.session.inner).state.last_seq, before);
            assert!(
                lock(&f.session.inner)
                    .state
                    .view
                    .planning
                    .as_ref()
                    .unwrap()
                    .enabled
            );
            input.implementation.as_mut().unwrap().goal = false;
            f.session.submit("human", input).unwrap();
            assert_eq!(lock(&f.session.inner).state.last_seq, before + 1);
        }
    }

    #[test]
    fn planning_handoff_is_one_input_with_exact_retry_after_mode_and_file_change() {
        let f = Fixture::new();
        f.present();
        f.hold_dispatch();
        let input = f.input();
        let before = lock(&f.session.inner).state.last_seq;
        f.session.submit("human", input.clone()).unwrap();
        let owner = lock(&f.session.inner);
        assert_eq!(owner.state.last_seq, before + 1);
        let planning = owner.state.view.planning.as_ref().unwrap();
        assert!(!planning.enabled);
        assert!(planning.proposal.is_none());
        assert_eq!(owner.state.queue(), std::slice::from_ref(&input));
        assert_eq!(text(&owner.state.session["settings"], "permissions"), "ask");
        drop(owner);
        std::fs::remove_file(f.root.join(&f.path)).unwrap();
        f.session.submit("other-controller", input.clone()).unwrap();
        let mut changed = input.clone();
        changed
            .implementation
            .as_mut()
            .unwrap()
            .content
            .push_str(" extra");
        assert_eq!(
            f.session.submit("human", changed).unwrap_err().code,
            crate::ErrorCode::Conflict
        );
        assert_eq!(lock(&f.session.inner).state.last_seq, before + 1);
    }

    #[test]
    fn planning_handoff_rejects_stale_bytes_versions_and_blockers_without_mutation() {
        let f = Fixture::new();
        f.present();
        let input = f.input();
        let before = lock(&f.session.inner).state.last_seq;
        let mut bad = input.clone();
        bad.implementation.as_mut().unwrap().content.push('x');
        assert_eq!(
            f.session.submit("human", bad).unwrap_err().code,
            crate::ErrorCode::Conflict
        );
        let mut bad = input.clone();
        bad.implementation.as_mut().unwrap().version.push('x');
        assert_eq!(
            f.session.submit("human", bad).unwrap_err().code,
            crate::ErrorCode::Conflict
        );
        for gate in [
            "save", "control", "goal", "child", "turn", "closed", "queue",
        ] {
            let saved = {
                let mut owner = lock(&f.session.inner);
                let saved = owner.state.clone();
                match gate {
                    "save" => owner.saving = true,
                    "control" => owner.controller = "other".into(),
                    "goal" => {
                        owner.state.view.goal = Some(ev_protocol::Goal {
                            status: ev_protocol::GOAL_WORKING.into(),
                            ..Default::default()
                        });
                    }
                    "child" => {
                        let view = &mut owner.state.view;
                        let child = ev_protocol::child_id(&view.session.id, "call");
                        for change in [
                            json!({"action":"start","call":"call","child":child,
                                "task":"test","permissions":"ask","status":"starting"}),
                            json!({"action":"update","child":child,"status":"done"}),
                        ] {
                            let event = serde_json::from_value(json!({"seq":view.last_seq+1,
                                "time":"2026-10-18T12:00:00Z","type":"delegation","delegation":change})).unwrap();
                            view.apply(&event).unwrap();
                        }
                    }
                    "turn" => {
                        owner.state.view.turn = Some("busy".into());
                        owner.state.turn = Some("busy".into());
                    }
                    "closed" => {
                        owner.state.view.closed = true;
                        owner.state.closed = true;
                    }
                    "queue" => {
                        let seq = owner.state.view.last_seq + 1;
                        owner.state.view.apply(&serde_json::from_value(json!({"seq":seq,"time":"2026-10-18T12:00:00Z","type":"input","input":{"id":"queued","text":"next","mode":"queue"}})).unwrap()).unwrap();
                    }
                    _ => unreachable!(),
                }
                saved
            };
            let error = f.session.submit("human", input.clone()).expect_err(gate);
            if gate == "goal" {
                assert_eq!(error.code, crate::ErrorCode::Conflict);
                assert_eq!(
                    error.message,
                    "Pause or clear the goal before changing Plan mode"
                );
            }
            let mut owner = lock(&f.session.inner);
            assert_eq!(owner.state.last_seq, before, "{gate}");
            owner.state = saved;
            owner.saving = false;
            owner.controller.clear();
        }
        assert_eq!(lock(&f.session.inner).state.last_seq, before);
        std::fs::write(f.root.join(&f.path), "changed externally").unwrap();
        assert_eq!(
            f.session.submit("human", input.clone()).unwrap_err().code,
            crate::ErrorCode::Conflict
        );
        std::fs::remove_file(f.root.join(&f.path)).unwrap();
        assert_eq!(
            f.session.submit("human", input).unwrap_err().code,
            crate::ErrorCode::Conflict,
            "a deleted draft definitively refuses the handoff instead of trapping clients in retry"
        );
        assert_eq!(lock(&f.session.inner).state.last_seq, before);
        assert!(
            lock(&f.session.inner)
                .state
                .view
                .planning
                .as_ref()
                .unwrap()
                .enabled
        );
    }

    #[test]
    fn planning_presentation_rejects_empty_large_unsafe_and_nonempty_arguments() {
        for case in ["empty", "large", "symlink", "arguments", "cancel"] {
            let f = Fixture::new();
            match case {
                "empty" => std::fs::write(f.root.join(&f.path), " \n").unwrap(),
                "large" => std::fs::write(
                    f.root.join(&f.path),
                    "x".repeat(ev_protocol::MAX_PLAN_BYTES + 1),
                )
                .unwrap(),
                "symlink" => {
                    std::fs::remove_file(f.root.join(&f.path)).unwrap();
                    std::os::unix::fs::symlink("/etc/passwd", f.root.join(&f.path)).unwrap();
                }
                _ => {}
            }
            let call = f.call(if case == "arguments" {
                json!({"path":"wrong"})
            } else {
                json!({})
            });
            let before = lock(&f.session.inner).state.last_seq;
            f.session
                .present_plan(&call, &AtomicBool::new(case == "cancel"))
                .unwrap();
            let owner = lock(&f.session.inner);
            assert_eq!(
                owner.state.last_seq,
                before + 1,
                "one failure result: {case}"
            );
            assert!(
                owner.state.message_records.last().unwrap().value()["failed"]
                    .as_bool()
                    .unwrap(),
                "{case}"
            );
            assert!(
                owner
                    .state
                    .view
                    .planning
                    .as_ref()
                    .unwrap()
                    .proposal
                    .is_none()
            );
        }
    }

    #[test]
    fn planning_summary_lists_a_presented_plan_until_it_is_revised() {
        let f = Fixture::new();
        assert!(f.session.info().get("proposal").is_none());
        let call = f.call(json!({}));
        f.session
            .present_plan(&call, &AtomicBool::new(false))
            .unwrap();
        // still in the presenting turn: not yet waiting for the reader.
        assert!(f.session.info().get("proposal").is_none());
        f.append(
            "turn.end",
            "turn_end",
            json!({"id":"planning","status":"done"}),
        );
        let file = f.session.read_file(&f.path).unwrap().0;
        let info = f.session.info();
        assert_eq!(info["status"], "idle");
        assert_eq!(info["proposal"], json!({"version":file["version"]}));
        f.session
            .save_file(
                "human",
                json!({"path":f.path,"version":file["version"],"content":"# Revised"}),
            )
            .unwrap();
        assert!(f.session.info().get("proposal").is_none());
    }

    #[test]
    fn planning_human_save_clears_readiness_using_absolute_edit_path() {
        let f = Fixture::new();
        f.present();
        let file = f.session.read_file(&f.path).unwrap().0;
        f.session
            .save_file(
                "human",
                json!({"path":f.path,"version":file["version"],"content":"# Revised"}),
            )
            .unwrap();
        assert!(
            lock(&f.session.inner)
                .state
                .view
                .planning
                .as_ref()
                .unwrap()
                .proposal
                .is_none()
        );
    }

    #[test]
    fn planning_late_presentation_cannot_restore_readiness_after_intervening_work() {
        for mutation in ["steer", "save", "cancel"] {
            let f = Fixture::new();
            let call = f.call(json!({}));
            let session = f.session.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            let stop = cancel.clone();
            AFTER_READ.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || match mutation {
                    "steer" => session
                        .submit(
                            "human",
                            Input {
                                id: new_id(),
                                text: "revise".into(),
                                mode: "steer".into(),
                                ..Default::default()
                            },
                        )
                        .unwrap(),
                    "save" => lock(&session.inner).saving = true,
                    "cancel" => stop.store(true, Ordering::Release),
                    _ => unreachable!(),
                }));
            });
            f.session.present_plan(&call, &cancel).unwrap();
            let mut owner = lock(&f.session.inner);
            assert!(
                owner.state.message_records.last().unwrap().value()["failed"]
                    .as_bool()
                    .unwrap(),
                "{mutation}"
            );
            assert!(
                owner
                    .state
                    .view
                    .planning
                    .as_ref()
                    .unwrap()
                    .proposal
                    .is_none(),
                "{mutation}"
            );
            owner.saving = false;
        }
    }

    #[test]
    fn planning_target_coordination_keeps_concurrent_save_after_final_result_append() {
        let f = Fixture::new();
        let version = f.input().implementation.unwrap().version;
        let call = f.call(json!({}));
        let session = f.session.clone();
        let path = f.path.clone();
        let (sender, saved) = std::sync::mpsc::channel();
        AFTER_READ.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let writer = session.clone();
                sender
                    .send(std::thread::spawn(move || {
                        writer.save_file(
                            "human",
                            json!({"path":path,"version":version,"content":"# Human revision"}),
                        )
                    }))
                    .unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !lock(&session.inner).saving {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "save did not reach target coordination"
                    );
                    std::thread::yield_now();
                }
            }));
        });
        f.session
            .present_plan(&call, &AtomicBool::new(false))
            .unwrap();
        saved.recv().unwrap().join().unwrap().unwrap();
        let owner = lock(&f.session.inner);
        let records: Vec<_> = owner.journal.records(0).collect();
        let result = records
            .iter()
            .position(|r| r["message"]["tool_call_id"] == "present")
            .unwrap();
        let save = records
            .iter()
            .position(|r| r["type"] == "file.edit")
            .unwrap();
        assert!(records[result]["message"]["failed"].as_bool().unwrap());
        assert!(
            result < save,
            "target coordination must span the final result append"
        );
        assert!(
            owner
                .state
                .view
                .planning
                .as_ref()
                .unwrap()
                .proposal
                .is_none()
        );
    }

    #[test]
    fn planning_restart_discards_undispatched_implementation_and_exact_retry_does_not_run_it() {
        let f = Fixture::new();
        f.present();
        f.hold_dispatch();
        let input = f.input();
        f.session.submit("human", input.clone()).unwrap();
        lock(&f.session.inner).cancel = None;
        f.manager.shutdown().unwrap();
        let manager = Manager::open(Config::new(f.root.join("sessions"))).unwrap();
        let id = lock(&f.session.inner).state.view.session.id.clone();
        let session = manager.get(&id).unwrap();
        let owner = lock(&session.inner);
        assert!(!owner.state.view.planning.as_ref().unwrap().enabled);
        assert_eq!(owner.state.view.goal.as_ref().unwrap().status, "paused");
        assert_eq!(owner.state.queue(), []);
        assert!(
            owner
                .journal
                .records(0)
                .any(|record| record["discard"]["input"] == input.id)
        );
        let seq = owner.state.last_seq;
        drop(owner);
        std::fs::remove_file(f.root.join(&f.path)).unwrap();
        session.submit("human", input).unwrap();
        let owner = lock(&session.inner);
        assert_eq!(owner.state.last_seq, seq);
        assert!(owner.state.turn.is_none());
        drop(owner);
        manager.shutdown().unwrap();
    }

    #[test]
    fn planning_pending_is_not_inherited_by_a_fork_and_activates_on_restart() {
        let f = Fixture::new();
        f.session.planning("human", false).unwrap();
        f.append("turn.start", "turn_start", json!({"id":"running"}));
        let (boundary, _) = f.session.planning_receipt("human", true, None).unwrap();
        f.session
            .record(json!({"role":"assistant","text":"current turn"}))
            .unwrap();
        let (id, cut) = {
            let owner = lock(&f.session.inner);
            (owner.state.view.session.id.clone(), owner.state.last_seq)
        };
        let fork = f.manager.fork(&id, &new_id(), cut).unwrap();
        {
            let owner = lock(&fork.inner);
            assert!(!owner.state.view.planning_enabled());
            assert_eq!(owner.state.view.planning_pending, None);
            assert!(owner.state.turn.is_none());
        }
        f.manager.shutdown().unwrap();
        let manager = Manager::open(Config::new(f.root.join("sessions"))).unwrap();
        let session = manager.get(&id).unwrap();
        {
            let owner = lock(&session.inner);
            assert!(owner.state.view.planning_enabled());
            assert_eq!(owner.state.view.planning_pending, None);
            assert!(owner.state.turn.is_none());
            assert_eq!(
                owner
                    .journal
                    .records(0)
                    .filter(|event| event["type"] == "turn.end"
                        && event["seq"].as_u64().is_some_and(|seq| seq > boundary))
                    .count(),
                1
            );
        }
        manager.shutdown().unwrap();
    }

    #[test]
    fn planning_fork_after_implementation_keeps_snapshot_but_not_live_readiness() {
        let f = Fixture::new();
        f.present();
        f.hold_dispatch();
        let input = f.input();
        f.session.submit("human", input.clone()).unwrap();
        lock(&f.session.inner).cancel = None;
        f.append("turn.start", "turn_start", json!({"id":"implementing"}));
        f.session
            .record(json!({"role":"user","input":input.id,"text":"accepted implementation"}))
            .unwrap();
        f.session
            .record(json!({"role":"assistant","text":"implemented"}))
            .unwrap();
        let boundary = lock(&f.session.inner).state.last_seq;
        f.append(
            "turn.end",
            "turn_end",
            json!({"id":"implementing","status":"done"}),
        );
        let source = lock(&f.session.inner).state.view.session.id.clone();
        let fork = f.manager.fork(&source, &new_id(), boundary).unwrap();
        let owner = lock(&fork.inner);
        assert!(owner.state.view.planning.is_none());
        assert!(owner.state.view.goal.is_none());
        assert_eq!(owner.state.queue(), []);
        assert!(
            owner
                .journal
                .records(0)
                .any(|record| record["input"]["implementation"]["content"]
                    == input.implementation.as_ref().unwrap().content)
        );
    }

    #[test]
    fn planning_handoff_read_race_keeps_uncertain_append_retryable() {
        let f = Fixture::new();
        f.present();
        f.hold_dispatch();
        let input = f.input();
        let concurrent = input.clone();
        let session = f.session.clone();
        AFTER_READ.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let mut owner = lock(&session.inner);
                owner.journal.fail_next_sync();
                // another reader accepted this exact input while our file read was in flight.
                assert!(
                    session
                        .append(
                            &mut owner,
                            "input",
                            "input",
                            json!(concurrent),
                            AppendClass::Normal
                        )
                        .is_err()
                );
                owner.controller = "other-controller".into();
            }));
        });
        assert_eq!(
            f.session.submit("human", input.clone()).unwrap_err().code,
            crate::ErrorCode::Unavailable
        );
        {
            let mut owner = lock(&f.session.inner);
            assert!(owner.journal.pending());
            assert!(!owner.state.view.seen(&input.id));
            assert!(owner.state.turn.is_none());
            owner.cancel = None;
            owner.stopping = true;
            f.session.repair_storage(&mut owner).unwrap();
            owner.stopping = false;
        }
        f.session.submit("human", input.clone()).unwrap();
        let owner = lock(&f.session.inner);
        assert_eq!(owner.state.queue(), std::slice::from_ref(&input));
        assert_eq!(
            owner.state.view.goal.as_ref().unwrap().objective,
            input.implementation.as_ref().unwrap().content
        );
        assert_eq!(
            owner
                .journal
                .records(0)
                .filter(|record| record["input"]["id"] == input.id)
                .count(),
            1
        );
    }

    /// Repairs a journal whose sync failed: a decision for an unknown
    /// approval commits what is pending before it is refused.
    fn repair(session: &Arc<Session>) {
        let decision = ev_protocol::Decision {
            approval: "none".into(),
            approved: true,
            reason: String::new(),
        };
        session.decide("human", decision).unwrap_err();
    }

    #[test]
    fn planning_noop_cannot_acknowledge_unresolved_storage() {
        let f = Fixture::new();
        f.session.planning("human", false).unwrap();
        f.append("turn.start", "turn_start", json!({"id":"running"}));
        lock(&f.session.inner).journal.fail_next_sync();
        assert_eq!(
            f.session.planning("human", true).unwrap_err().code,
            crate::ErrorCode::Unavailable
        );
        assert_eq!(
            f.session.planning("human", false).unwrap_err().code,
            crate::ErrorCode::Unavailable
        );
        repair(&f.session);
        let owner = lock(&f.session.inner);
        assert!(owner.state.view.planning_enabled());
        assert_eq!(owner.state.view.planning_pending, None);
        assert!(owner.state.turn.is_none());
        assert_eq!(
            owner
                .journal
                .records(0)
                .filter(|event| event["type"] == "turn.end")
                .count(),
            1
        );
    }

    #[test]
    fn unrelated_repair_dispatches_a_pending_plan_once() {
        for closing in [false, true] {
            let script = crate::tests::Script::default();
            let f = Fixture::with_runtime(Some(Arc::new(script.clone())));
            f.present();
            let mut input = f.input();
            input.implementation.as_mut().unwrap().goal = false;
            lock(&f.session.inner).journal.fail_next_sync();
            assert_eq!(
                f.session.submit("human", input.clone()).unwrap_err().code,
                crate::ErrorCode::Unavailable
            );
            assert!(lock(&f.session.inner).journal.pending());
            assert!(script.requests().is_empty());

            if closing {
                f.session.close("human").unwrap();
            } else {
                repair(&f.session);
                // no new input or retry should be needed to wake the worker.
                assert!(
                    lock(&f.session.inner).state.turn.is_some() || !script.requests().is_empty(),
                    "repair did not dispatch the plan"
                );
                crate::tests::done(&f.session);
            }
            f.session.submit("human", input.clone()).unwrap();
            assert_eq!(script.requests().len(), usize::from(!closing));
            assert_eq!(lock(&f.session.inner).state.queue(), []);
            let events = f.session.events();
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event["input"]["id"] == input.id)
                    .count(),
                1
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event["message"]["input"] == input.id)
                    .count(),
                usize::from(!closing)
            );
        }
    }

    #[test]
    fn planning_handoff_storage_fault_retry_records_at_most_one_input() {
        for sync in [false, true] {
            let f = Fixture::new();
            f.present();
            f.hold_dispatch();
            let input = f.input();
            {
                let mut owner = lock(&f.session.inner);
                if sync {
                    owner.journal.fail_next_sync();
                } else {
                    owner.journal.fail_next_write_after(12);
                }
            }
            assert_eq!(
                f.session.submit("human", input.clone()).unwrap_err().code,
                crate::ErrorCode::Unavailable
            );
            // neither a temporarily blocked repair nor lost control resolves the append.
            lock(&f.session.inner).controller = "human".into();
            for client in ["human", "other-controller"] {
                assert_eq!(
                    f.session.submit(client, input.clone()).unwrap_err().code,
                    crate::ErrorCode::Unavailable,
                    "retain the exact attempt until repair: {client}"
                );
            }
            {
                let mut owner = lock(&f.session.inner);
                assert!(owner.journal.pending());
                assert!(!owner.state.view.seen(&input.id));
                assert!(owner.state.turn.is_none());
                assert_eq!(owner.state.queue(), []);
                owner.cancel = None;
                owner.stopping = true;
                f.session.repair_storage(&mut owner).unwrap();
                owner.stopping = false;
            }
            f.session.submit("human", input.clone()).unwrap();
            f.session.submit("human", input.clone()).unwrap();
            let owner = lock(&f.session.inner);
            let count = owner
                .journal
                .records(0)
                .filter(|record| record["input"]["id"] == input.id)
                .count();
            assert_eq!(count, 1);
            assert!(!owner.state.view.planning.as_ref().unwrap().enabled);
        }
    }
}
