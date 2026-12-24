//! A one-turn, exact-batch grant. The target never sees a controller command.
use super::{
    AppendClass, AtomicBool, MetaChange, Ordering, Result, Session, SessionError, Sha256, ToolCall,
    ToolResult, json, lock,
};
use crate::{Arc, ErrorCode, Inner, Manager, Value, check_loaded};
use bytes::Bytes;
use ev_protocol::DelegatedMeta;
use ev_tools::sessions::{GuardedEdit, MAX_EDIT_REVIEW_BYTES};
use sha2::Digest as _;

mod archive;
mod review;
mod submit;

impl Session {
    /// Refuses a caller that could not make a delegated write now.
    pub(crate) fn check_delegating(&self, cancel: &AtomicBool) -> Result<()> {
        Source::observe(&lock(&self.inner), cancel).map(drop)
    }

    pub(crate) fn delegated_async_answer(
        &self,
        call: &ToolCall,
        proposal: &ev_tools::sessions::AsyncCardAnswer,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        use ev_protocol::async_question::{Action, Operation, Request};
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
        let asked = |title: &str, lines: &[Bytes]| {
            format!(
                "To {}{}",
                review::session(&target.session, title),
                review::answers(review::card(lines, &target.question), answers)
            )
        };
        let shown = self.review(&target.session, asked);
        let effect = format!(
            "Answer this async question as the assistant without taking control. This may start an idle session and does not approve any tool action.\n{shown}"
        );
        let source = self.approve_delegated(call, &effect, cancel, policy)?;
        let uncertain = |why: &str| json!({"status":"uncertain","operation_id":operation_id,"message":unreadable(why)});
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
            (&target.session, TargetGuard::Lineage(&target.lineage)),
            policy,
            |found| {
                let lines = match found {
                    Recorded::Unreadable(why) => return Ok(Some((uncertain(&why), None))),
                    Recorded::Journal(journal) => journal.lines,
                };
                let Some(record) = records(lines, &request.operation_id).find(|record| {
                    record["async_question"]["operation_id"].as_str() == Some(&request.operation_id)
                }) else {
                    return Ok(None);
                };
                let done: Operation = serde_json::from_value(record["async_question"].clone())?;
                if done.question != request.target.question
                    || done.action != request.action
                    || done.origin.as_deref() != Some(&origin)
                {
                    return Err(SessionError::conflict(
                        "async operation was reused with different arguments",
                    ));
                }
                let seq = record["seq"].as_u64().unwrap_or_default();
                Ok(Some((json!(done.receipt(seq)), None)))
            },
            |target, owner| {
                Self::unchanged(owner, &shown, asked)?;
                let (receipt, start) = target.question_operation_locked(
                    owner,
                    &source.session,
                    &request,
                    Some(&origin),
                )?;
                Ok((json!(receipt), start.then(|| target.clone())))
            },
        )?;
        if let Some(target) = start {
            target.start_turn();
        }
        if receipt["status"] == "uncertain" {
            return Ok(receipt);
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
        let asked = |title: &str, lines: &[Bytes]| {
            format!(
                "To {}{}",
                review::session(&request.session, title),
                review::answers(review::blocking(lines, &request.question), &request.answers)
            )
        };
        let shown = self.review(&request.session, asked);
        let effect = format!("Answer this blocking question without taking control.\n{shown}");
        let source = self.approve_delegated(call, &effect, cancel, policy)?;
        let operation = source.operation_id("delegated-answer-v1", &request.operation_id)?;
        let answer = json!({"question": request.question, "answers": request.answers, "delegated": {"session": source.session, "incarnation": source.incarnation, "operation_id": request.operation_id, "operation": operation, "turn": request.turn}});
        self.with_delegated_target(
            &source,
            cancel,
            (&request.session, TargetGuard::Incarnation(&request.incarnation)),
            policy,
            |found| {
                let lines = match found {
                    Recorded::Unreadable(why) => {
                        return Ok(Some(json!({"status":"uncertain","question":request.question,
                            "operation_id":request.operation_id,"message":unreadable(&why)})));
                    }
                    Recorded::Journal(journal) if journal.is(&request.incarnation) => journal.lines,
                    Recorded::Journal(_) => return Ok(None),
                };
                let Some(event) = records(lines, &operation).find(|event| {
                    crate::text(event, "type") == "answer"
                        && event["answer"]["delegated"]["operation"].as_str() == Some(&operation)
                }) else {
                    return Ok(None);
                };
                if event["answer"] != answer {
                    return Err(SessionError::conflict("answer operation was reused with different arguments"));
                }
                Ok(Some(json!({"status":"accepted","question":request.question,"seq":event["seq"],"duplicate":true})))
            },
            |target, owner| {
                Self::unchanged(owner, &shown, asked)?;
                target.answer_blocking_locked(
                    owner,
                    &source.session,
                    &request.incarnation,
                    &request.turn,
                    answer.clone(),
                )?;
                Ok(json!({"status":"accepted","question":request.question,"seq":owner.state.last_seq,"duplicate":false}))
            },
        )
    }
}

type Policy = fn(&std::path::Path) -> Result<()>;

#[derive(Clone, Copy)]
enum TargetGuard<'a> {
    Incarnation(&'a str),
    Lineage(&'a str),
}

/// What can be read of a target before any guard on it: an exact retry is
/// answered from its journal, whoever holds the session by now.
enum Recorded<'a> {
    Journal(TargetJournal<'a>),
    /// Nothing can be said about earlier work, so nothing may be refused.
    Unreadable(String),
}

struct TargetJournal<'a> {
    incarnation: Option<&'a str>,
    lines: &'a [Bytes],
    /// The owner, when the target is loaded.
    owner: Option<&'a Inner>,
}

impl TargetJournal<'_> {
    fn is(&self, incarnation: &str) -> bool {
        self.incarnation == Some(incarnation)
    }
}

/// The records naming `needle`, a cheap superset of those sought.
fn records<'a>(lines: &'a [Bytes], needle: &'a str) -> impl Iterator<Item = Value> + 'a {
    let finder = memchr::memmem::Finder::new(needle.as_bytes());
    lines
        .iter()
        .filter(move |line| finder.find(line).is_some())
        .map(|line| crate::journal::decode(line))
}

fn unreadable(why: &str) -> String {
    format!(
        "the target cannot be read ({why}); this may already have been done. Retry only with the same operation and arguments"
    )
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
        if !crate::assistant::is_standing(&owner.state.session) || session.parent.is_some() {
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
        // No model-controlled data can change this grant or use it on a
        // later call. Do not hold either lock while waiting for approval.
        let results: Vec<_> = edits.iter().map(|edit| {
            self.apply_metadata_row(&source, edit, cancel).unwrap_or_else(|error| {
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
                "the proposal is over the 4 KiB one approval shows; send fewer targets or shorter text",
            ));
        }
        self.approve_with(call, effect, true, cancel)?
            .map_err(|reason| SessionError::new(ErrorCode::Forbidden, reason))?;
        Ok(source)
    }

    fn apply_metadata_row(
        &self,
        source: &Source,
        edit: &GuardedEdit,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let change = source.change(edit)?;
        let receipt = |seq, duplicate| json!({"session":edit.session,"operation_id":edit.operation_id,"status":"applied","seq":seq,"duplicate":duplicate});
        self.with_delegated_target(
            source,
            cancel,
            (&edit.session, TargetGuard::Incarnation(&edit.incarnation)),
            crate::peers::allow_delegated_metadata,
            |found| {
                let lines = match found {
                    Recorded::Unreadable(why) => {
                        return Ok(Some(
                            json!({"session":edit.session,"operation_id":edit.operation_id,
                            "status":"uncertain","message":unreadable(&why)}),
                        ));
                    }
                    Recorded::Journal(journal) if journal.is(&edit.incarnation) => journal.lines,
                    Recorded::Journal(_) => return Ok(None),
                };
                let Some(record) = records(lines, &change.request)
                    .find(|record| record["meta"]["request"].as_str() == Some(&change.request))
                else {
                    return Ok(None);
                };
                let done: MetaChange = serde_json::from_value(record["meta"].clone())?;
                if done.proposal != change.proposal {
                    return Err(SessionError::conflict(
                        "operation ID belongs to different metadata arguments",
                    ));
                }
                Ok(Some(receipt(
                    record["seq"].as_u64().unwrap_or_default(),
                    true,
                )))
            },
            |target, owner| {
                let change = change.clone();
                Self::write_metadata(target, owner, edit, change, receipt)
            },
        )
    }

    fn with_delegated_target<T>(
        &self,
        source: &Source,
        cancel: &AtomicBool,
        target: (&str, TargetGuard<'_>),
        policy: Policy,
        recorded: impl Fn(Recorded<'_>) -> Result<Option<T>>,
        apply: impl FnOnce(&Arc<Session>, &mut Inner) -> Result<T>,
    ) -> Result<T> {
        self.with_delegated_owner(
            source,
            cancel,
            target,
            policy,
            recorded,
            |target, mut owner| apply(target, &mut owner),
        )
    }

    /// Answers from `recorded` if the target already holds this operation,
    /// and only then holds it to the guards a fresh write must pass.
    fn with_delegated_owner<T>(
        &self,
        source: &Source,
        cancel: &AtomicBool,
        (id, guard): (&str, TargetGuard<'_>),
        policy: Policy,
        recorded: impl Fn(Recorded<'_>) -> Result<Option<T>>,
        apply: impl for<'a> FnOnce(&'a Arc<Session>, std::sync::MutexGuard<'a, Inner>) -> Result<T>,
    ) -> Result<T> {
        if source.session == id {
            return Err(SessionError::invalid(
                "delegated operations cannot target the standing assistant itself",
            ));
        }
        let manager = self.manager()?;
        let found = |why: &str| {
            recorded(Recorded::Unreadable(why.into()))?
                .ok_or_else(|| SessionError::unavailable(why.to_owned()))
        };
        if let Some(target) = manager.loaded(id) {
            let caller = lock(&self.inner);
            // Never block on another owner while holding the caller's lock.
            let Ok(owner) = target.inner.try_lock() else {
                return found("target owner is busy");
            };
            source.check(&caller, cancel)?;
            policy(&target.config.config_directory)?;
            if !owner.unloaded {
                let journal = TargetJournal {
                    incarnation: owner.state.view.session.incarnation.as_deref(),
                    lines: owner.journal.lines(),
                    owner: Some(&owner),
                };
                if let Some(done) = recorded(Recorded::Journal(journal))? {
                    return Ok(done);
                }
                Self::check_delegated_target(&manager, &owner, id, guard)?;
                target.action(&owner, &source.session)?;
                // A controller named the same as the assistant session ID is
                // still a controller. Never infer that it delegated control.
                if !owner.controller.is_empty() {
                    return Err(SessionError::new(
                        ErrorCode::NotController,
                        "a client controls this target; no takeover was attempted",
                    ));
                }
                crate::refuse_disabled_reclaim(&owner.state)?;
                return apply(&target, owner);
            }
        }
        source.check(&lock(&self.inner), cancel)?;
        policy(&self.config.config_directory)?;
        // Reading an unloaded target neither loads nor recovers it.
        let done = manager.passive_journal(id, |incarnation, lines| {
            recorded(Recorded::Journal(TargetJournal {
                incarnation,
                lines,
                owner: None,
            }))
        });
        match done {
            Ok(done) => done?.ok_or_else(|| {
                SessionError::unavailable(
                    "target owner is not loaded; delegated operations do not load or recover sessions",
                )
            }),
            Err(error) => found(&error.message),
        }
    }

    fn check_delegated_target(
        manager: &Manager,
        owner: &Inner,
        id: &str,
        guard: TargetGuard<'_>,
    ) -> Result<()> {
        if manager.stopped.load(Ordering::Acquire)
            || owner.ending()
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
                owner,
                Some(expected),
                "session_incarnation_mismatch",
            ),
            TargetGuard::Lineage(expected)
                if owner.state.view.async_lineage() != Some(expected) =>
            {
                Err(SessionError::conflict(
                    "async question belongs to another journal",
                ))
            }
            TargetGuard::Lineage(_) => Ok(()),
        }
    }

    fn write_metadata(
        target: &Session,
        owner: &mut Inner,
        edit: &GuardedEdit,
        change: MetaChange,
        receipt: impl Fn(u64, bool) -> Value,
    ) -> Result<Value> {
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
