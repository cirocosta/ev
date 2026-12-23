//! A one-turn, exact-batch grant. The target never sees a controller command.
use super::{
    AppendClass, AtomicBool, MetaChange, Ordering, Result, Session, SessionError, Sha256, ToolCall,
    ToolResult, json, lock,
};
use crate::{Arc, ErrorCode, Inner, Manager, Value, check_loaded};
use ev_protocol::DelegatedMeta;
use ev_tools::sessions::{GuardedEdit, MAX_EDIT_REVIEW_BYTES};
use sha2::Digest as _;

mod archive;
mod submit;

impl Session {
    pub(crate) fn delegated_async_answer(
        &self,
        call: &ToolCall,
        proposal: &ev_tools::sessions::AsyncCardAnswer,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        use ev_protocol::async_question::{Action, Request};
        let ev_tools::sessions::AsyncCardAnswer::AsyncCard {
            target,
            operation_id,
            allow_start,
            answers,
        } = proposal;
        if self.config.owner_domain.as_ref() != Some(&target.owner) || !allow_start {
            return Err(SessionError::invalid(
                "async reply must target this owner and permit startup",
            ));
        }
        let policy = crate::peers::allow_delegated_submit;
        let effect = format!(
            "Answer this exact async question as the assistant without taking control. This may start an idle session and does not approve any tool action:\n{}",
            serde_json::to_string_pretty(proposal)?
        );
        let source = self.approve_delegated(call, &effect, cancel, policy)?;
        let manager = self.manager()?;
        let request = Request {
            target: target.clone(),
            operation_id: source.operation_id("delegated-async-answer-v1", operation_id)?,
            take_control: false,
            action: Action::Reply {
                answers: answers
                    .iter()
                    .map(|reply| ev_protocol::Reply {
                        options: reply.options.clone(),
                        text: reply.text.clone(),
                    })
                    .collect(),
            },
        };
        let origin = format!(
            "{}{}/{}",
            ev_protocol::INPUT_FROM_DELEGATED_PREFIX,
            source.session,
            source.incarnation
        );
        let (receipt, start) = self.with_delegated_target(
            &source,
            cancel,
            &manager,
            (&target.session, TargetGuard::Lineage(&target.lineage)),
            policy,
            |target, owner| {
                let (receipt, start) = target.question_operation_locked(
                    owner,
                    &source.session,
                    &request,
                    Some(&origin),
                )?;
                Ok((receipt, start.then(|| target.clone())))
            },
        )?;
        if let Some(target) = start {
            target.start_turn();
        }
        Ok(json!({"status":"accepted","operation_id":operation_id,"receipt":receipt}))
    }

    pub(crate) fn delegated_answer(
        &self,
        call: &ToolCall,
        request: &ev_tools::sessions::SessionAnswer,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let policy = crate::peers::allow_delegated_submit;
        let effect = format!(
            "Answer this exact blocking question without taking control:\n{}",
            serde_json::to_string_pretty(request)?
        );
        let source = self.approve_delegated(call, &effect, cancel, policy)?;
        let manager = self.manager()?;
        let operation = source.operation_id("delegated-answer-v1", &request.operation_id)?;
        let answer = json!({"question": request.question, "answers": request.answers, "delegated": {"session": source.session, "incarnation": source.incarnation, "operation_id": request.operation_id, "operation": operation, "turn": request.turn}});
        self.with_delegated_target(
            &source,
            cancel,
            &manager,
            (&request.session, TargetGuard::Incarnation(&request.incarnation)),
            policy,
            |target, owner| {
                if let Some(event) = owner.journal.mentioning(&operation).find(|event| {
                    crate::text(event, "type") == "answer"
                        && event["answer"]["delegated"]["operation"].as_str() == Some(&operation)
                }) {
                    if event["answer"] != answer {
                        return Err(SessionError::conflict("answer operation was reused with different arguments"));
                    }
                    return Ok(json!({"status":"accepted","question":request.question,"seq":event["seq"],"duplicate":true}));
                }
                target.answer_blocking_locked(
                    owner,
                    &source.session,
                    &request.incarnation,
                    &request.turn,
                    answer,
                )?;
                Ok(json!({"status":"accepted","question":request.question,"seq":owner.state.last_seq,"duplicate":false}))
            },
        )
    }
}

type Policy = fn(&std::path::Path) -> Result<()>;

enum TargetGuard<'a> {
    Incarnation(&'a str),
    Lineage(&'a str),
}

#[derive(PartialEq, Eq)]
struct Source {
    session: String,
    incarnation: String,
    turn: String,
    controller_revision: u64,
}

impl Source {
    fn observe(owner: &Inner, cancel: &AtomicBool) -> Result<Self> {
        check_loaded(owner)?;
        let session = &owner.state.view.session;
        if session.assistant.is_none() || session.parent.is_some() {
            return Err(SessionError::new(
                ErrorCode::Forbidden,
                "only the standing assistant can propose cross-session edits",
            ));
        }
        if let Some(reason) = crate::runtime::refuses(&session.settings) {
            return Err(SessionError::new(ErrorCode::Forbidden, reason));
        }
        // ordinary input does not claim control, so none is required: a person
        // approves each action, and the revision refuses a later takeover.
        if owner.ending()
            || owner.cascading
            || cancel.load(Ordering::Acquire)
            || crate::runtime::steering(owner)
            || !owner
                .cancel
                .as_deref()
                .is_some_and(|current| std::ptr::eq(current, cancel))
        {
            return Err(SessionError::conflict(
                "the assistant needs an unchanged active turn",
            ));
        }
        Ok(Self {
            session: session.id.clone(),
            incarnation: session
                .incarnation
                .clone()
                .ok_or_else(|| SessionError::conflict("assistant incarnation unavailable"))?,
            turn: owner
                .state
                .turn
                .clone()
                .ok_or_else(|| SessionError::conflict("assistant turn ended"))?,
            controller_revision: owner.controller_revision,
        })
    }

    fn check(&self, owner: &Inner, cancel: &AtomicBool) -> Result<()> {
        if Self::observe(owner, cancel)? != *self {
            return Err(SessionError::conflict(
                "the approving assistant turn or controller changed",
            ));
        }
        Ok(())
    }

    fn operation_id(&self, domain: &str, operation: &str) -> Result<String> {
        // The same assistant chapter can recover its receipt in a later turn.
        let bytes = serde_json::to_vec(&(domain, &self.session, &self.incarnation, operation))?;
        Ok(format!("{:x}", Sha256::digest(bytes))[..32].into())
    }

    fn change(&self, edit: &GuardedEdit) -> Result<MetaChange> {
        let proposal = serde_json::to_vec(edit)?;
        Ok(MetaChange {
            title: edit.title.as_ref().map(|title| title.text.clone()),
            description: edit.summary.as_ref().map(|summary| summary.text.clone()),
            client: self.session.clone(),
            session_authored: true,
            delegated: Some(DelegatedMeta {
                assistant_session: self.session.clone(),
                assistant_incarnation: self.incarnation.clone(),
                assistant_turn: self.turn.clone(),
                summary_through: edit.summary.as_ref().map(|summary| summary.through),
            }),
            proposal: format!("{:x}", Sha256::digest(proposal)),
            request: self.operation_id("delegated-metadata-v1", &edit.operation_id)?,
        })
    }
}

impl Session {
    pub(super) fn delegated_metadata(
        &self,
        call: &ToolCall,
        edits: &[GuardedEdit],
        cancel: &AtomicBool,
    ) -> ToolResult {
        match self.approve_metadata_batch(call, edits, cancel) {
            Ok(value) => ToolResult::text(value.to_string()),
            Err(error) => ToolResult::failure(error),
        }
    }

    fn approve_metadata_batch(
        &self,
        call: &ToolCall,
        edits: &[GuardedEdit],
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let policy = crate::peers::allow_delegated_metadata;
        // Show the exact proposal; do not read old titles into a different
        // journal. Revision guards bind any existing human-set titles.
        let effect = format!(
            "Approve these exact cross-session metadata edits, including replacement of any human-set titles. Omitted fields stay unchanged. The sessions are not started or claimed. Some edits may be refused.\n{}",
            serde_json::to_string_pretty(edits)?,
        );
        let source = self.approve_delegated(call, &effect, cancel, policy)?;
        let manager = self.manager()?;
        // No model-controlled data can change this grant or use it on a
        // later call. Do not hold either lock while waiting for approval.
        let results: Vec<_> = edits.iter().map(|edit| {
            self.apply_metadata_row(&manager, &source, edit, cancel).unwrap_or_else(|error| {
                json!({"session":edit.session,"operation_id":edit.operation_id,"status":"refused","message":error.message})
            })
        }).collect();
        Ok(json!({"results":results}))
    }

    fn approve_delegated(
        &self,
        call: &ToolCall,
        effect: &str,
        cancel: &AtomicBool,
        policy: Policy,
    ) -> Result<Source> {
        let source = Source::observe(&lock(&self.inner), cancel)?;
        policy(&self.config.config_directory)?;
        if effect.len() > MAX_EDIT_REVIEW_BYTES {
            return Err(SessionError::invalid(
                "proposal exceeds the full approval display bound",
            ));
        }
        self.approve_with(call, effect, true, cancel)?
            .map_err(|reason| SessionError::new(ErrorCode::Forbidden, reason))?;
        Ok(source)
    }

    fn apply_metadata_row(
        &self,
        manager: &Manager,
        source: &Source,
        edit: &GuardedEdit,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let change = source.change(edit)?;
        self.with_delegated_target(
            source,
            cancel,
            manager,
            (&edit.session, TargetGuard::Incarnation(&edit.incarnation)),
            crate::peers::allow_delegated_metadata,
            |target, owner| Self::write_metadata(target, owner, edit, change),
        )
    }

    fn with_delegated_target<T>(
        &self,
        source: &Source,
        cancel: &AtomicBool,
        manager: &Manager,
        target: (&str, TargetGuard<'_>),
        policy: Policy,
        apply: impl FnOnce(&Arc<Session>, &mut Inner) -> Result<T>,
    ) -> Result<T> {
        self.with_delegated_owner(
            source,
            cancel,
            manager,
            target,
            policy,
            |target, mut owner| apply(target, &mut owner),
        )
    }

    fn with_delegated_owner<T>(
        &self,
        source: &Source,
        cancel: &AtomicBool,
        manager: &Manager,
        (id, guard): (&str, TargetGuard<'_>),
        policy: Policy,
        apply: impl for<'a> FnOnce(&'a Arc<Session>, std::sync::MutexGuard<'a, Inner>) -> Result<T>,
    ) -> Result<T> {
        if source.session == id {
            return Err(SessionError::invalid(
                "delegated operations cannot target the standing assistant itself",
            ));
        }
        let target = manager.loaded(id).ok_or_else(|| {
            SessionError::unavailable(
                "target owner is not loaded; delegated operations do not load or recover sessions",
            )
        })?;
        let caller = lock(&self.inner);
        // Never block on another owner while holding the caller's lock.
        let owner = target
            .inner
            .try_lock()
            .map_err(|_| SessionError::conflict("target owner is busy"))?;
        source.check(&caller, cancel)?;
        policy(&target.config.config_directory)?;
        if manager.stopped.load(Ordering::Acquire)
            || owner.ending()
            || owner.unloaded
            || owner.state.delete.is_some()
            || owner.state.view.session.assistant.is_some()
        {
            return Err(SessionError::closed());
        }
        if owner.state.view.session.id != id {
            return Err(SessionError::not_found());
        }
        match guard {
            TargetGuard::Incarnation(expected) => crate::input::check_incarnation(
                &owner,
                Some(expected),
                "session_incarnation_mismatch",
            )?,
            TargetGuard::Lineage(expected)
                if owner.state.view.async_lineage() != Some(expected) =>
            {
                return Err(SessionError::conflict(
                    "async question belongs to another journal",
                ));
            }
            TargetGuard::Lineage(_) => {}
        }
        target.action(&owner, &source.session)?;
        // A controller named the same as the assistant session ID is still
        // a controller. Never infer that it delegated control to this tool.
        if !owner.controller.is_empty() {
            return Err(SessionError::new(
                ErrorCode::NotController,
                "a client controls this target; no takeover was attempted",
            ));
        }
        crate::refuse_disabled_reclaim(&owner.state)?;
        apply(&target, owner)
    }

    fn write_metadata(
        target: &Session,
        owner: &mut Inner,
        edit: &GuardedEdit,
        change: MetaChange,
    ) -> Result<Value> {
        let receipt = |seq, duplicate| json!({"session":edit.session,"operation_id":edit.operation_id,"status":"applied","seq":seq,"duplicate":duplicate});
        if let Some(done) = owner.state.view.meta_requests.get(&change.request) {
            if !done.same_content(&change) {
                return Err(SessionError::conflict(
                    "operation ID belongs to different metadata arguments",
                ));
            }
            return Ok(receipt(done.seq, true));
        }
        let uncertain = || {
            json!({"session":edit.session,"operation_id":edit.operation_id,"status":"uncertain",
            "message":"target storage needs reconciliation; do not retry with a different operation ID or changed arguments"})
        };
        if owner.broken.is_some() {
            return Ok(uncertain());
        }
        let meta = &owner.state.view.meta;
        if edit
            .title
            .as_ref()
            .is_some_and(|title| title.revision != meta.title_revision)
            || edit
                .summary
                .as_ref()
                .is_some_and(|summary| summary.revision != meta.description_revision)
        {
            return Err(SessionError::conflict(
                "supplied metadata field changed; no fields were written",
            ));
        }
        if edit
            .summary
            .as_ref()
            .is_some_and(|summary| summary.through > owner.state.last_seq)
        {
            return Err(SessionError::conflict(
                "summary cursor is beyond the target journal",
            ));
        }
        match target.append(
            owner,
            "meta",
            "meta",
            serde_json::to_value(change)?,
            AppendClass::Normal,
        ) {
            Ok(()) => Ok(receipt(owner.state.last_seq, false)),
            Err(_) if owner.broken.is_some() => Ok(uncertain()),
            Err(error) => Err(error),
        }
    }
}
