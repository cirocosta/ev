use super::{AppendClass, Inner, Result, Session, SessionError, check_loaded, lock, new_id};
use ev_protocol::async_question::{
    self as aq, Action, Detail, Operation, Post, Receipt, Record, Request, Target,
};
use ev_protocol::model::{ToolCall, ToolSpec};
use ev_tools::ToolResult;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) const KEY: &str = "async_question";

pub(super) fn spec() -> ToolSpec {
    ToolSpec {
        name: aq::TOOL.into(),
        description: "Post one to four questions without waiting. The receipt means posted, not answered. Continue independent work; pause dependent work if an answer gates scope or a consequential action. This tool does not grant approval or choose an option. Use ask when the turn needs to wait.".into(),
        parameters: json!({"type":"object","required":["questions"],"additionalProperties":false,
            "properties":{"questions":{"type":"array","minItems":1,"maxItems":4,"items":{
                "type":"object","required":["question"],"additionalProperties":false,"properties":{
                    "question":{"type":"string","maxLength":500},"hint":{"type":"string","maxLength":4000},
                    "multiple":{"type":"boolean"},"options":{"type":"array","description":"Omit or use an empty list for free text only; otherwise give two to five suggestions.","maxItems":5,"items":{
                        "type":"object","required":["title"],"additionalProperties":false,"properties":{
                            "title":{"type":"string","maxLength":100},"description":{"type":"string","maxLength":1000},"recommended":{"type":"boolean"}
                        }
                    }}
                }
            }}}
        }),
    }
}

impl Session {
    pub(super) fn ask_async(&self, call: &ToolCall, cancel: &AtomicBool) -> Result<ToolResult> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Args {
            questions: Vec<ev_protocol::Query>,
        }
        // The provider adapter already parsed tool JSON. Bound it before
        // allocating the typed question bundle, including ignored fields.
        if serde_json::to_writer(
            ArgumentBudget(aq::MAX_QUESTIONS_BYTES + 1024),
            &call.arguments,
        )
        .is_err()
        {
            return Ok(ToolResult::failure(
                "ask_async arguments exceed the wire budget",
            ));
        }
        let Args { questions } = match Args::deserialize(&call.arguments) {
            Ok(typed) => typed,
            Err(error) => return Ok(ToolResult::failure(error.to_string())),
        };
        let mut owner = lock(&self.inner);
        if cancel.load(Ordering::Acquire) || owner.stopping {
            return Ok(ToolResult::failure("turn is stopping"));
        }
        let Some(turn) = owner.state.turn.as_ref() else {
            return Ok(ToolResult::failure("ask_async requires an active turn"));
        };
        if let Some(post) = owner.state.view.async_post(turn, &call.id) {
            return Ok(if post.questions == questions {
                posted(&post.id)
            } else {
                ToolResult::failure("ask_async call already posted with different questions")
            });
        }
        let id = new_id();
        let record = Record::Posted(Post {
            id: id.clone(),
            turn: turn.clone(),
            call_id: call.id.clone(),
            questions,
        });
        if let Err(error) = owner.state.view.check_async_record(&record) {
            return Ok(ToolResult::failure(error));
        }
        self.append(
            &mut owner,
            aq::EVENT,
            KEY,
            json!(record),
            AppendClass::Normal,
        )?;
        Ok(posted(&id))
    }

    pub fn questions(
        &self,
        domain: &ev_protocol::OwnerDomain,
        question: Option<&str>,
    ) -> Result<Vec<Detail>> {
        let owner = lock(&self.inner);
        check_loaded(&owner)?;
        let state = &owner.state.view;
        let mut cards: Vec<_> = match question {
            Some(id) => vec![
                state
                    .async_card(id)
                    .ok_or_else(|| SessionError::conflict("unknown async question"))?,
            ],
            None => state.outstanding_questions().collect(),
        };
        cards.sort_unstable_by_key(|card| card.seq);
        Ok(cards
            .into_iter()
            .map(|card| Detail {
                target: Target {
                    owner: domain.clone(),
                    session: state.session.id.clone(),
                    lineage: state
                        .async_lineage()
                        .expect("posted card has a durable lineage")
                        .into(),
                    question: card.post.id.clone(),
                },
                card: card.clone(),
            })
            .collect())
    }

    pub fn question_operation(
        self: &Arc<Self>,
        client: &str,
        request: &Request,
    ) -> Result<Receipt> {
        let mut owner = lock(&self.inner);
        let (receipt, start_turn) =
            self.question_operation_locked(&mut owner, client, request, None)?;
        drop(owner);
        if start_turn {
            self.start_turn();
        }
        Ok(receipt)
    }

    /// Admit an already-authorized delegated reply. The caller must authenticate
    /// the origin and authorize this exact request before entering this method.
    #[cfg(test)]
    pub(super) fn delegated_question_operation(
        self: &Arc<Self>,
        domain: &ev_protocol::OwnerDomain,
        origin: &str,
        request: &Request,
    ) -> Result<Receipt> {
        if &request.target.owner != domain
            || origin.trim().is_empty()
            || request.take_control
            || !matches!(request.action, Action::Reply { .. })
        {
            return Err(SessionError::invalid("invalid delegated async reply"));
        }
        let mut owner = lock(&self.inner);
        let (receipt, start_turn) =
            self.question_operation_locked(&mut owner, origin, request, Some(origin))?;
        drop(owner);
        if start_turn {
            self.start_turn();
        }
        Ok(receipt)
    }

    pub(super) fn question_operation_locked(
        &self,
        owner: &mut Inner,
        client: &str,
        request: &Request,
        origin: Option<&str>,
    ) -> Result<(Receipt, bool)> {
        if !aq::valid_id(&request.operation_id) || !aq::valid_id(&request.target.question) {
            return Err(SessionError::invalid(
                "operation and question require lowercase 32-hex IDs",
            ));
        }
        let check_target = |owner: &Inner| {
            if owner.unloaded || owner.state.archive.is_some() {
                return Err(SessionError::closed());
            }
            if owner.state.view.session.id != request.target.session
                || owner.state.view.async_lineage() != Some(request.target.lineage.as_str())
            {
                return Err(SessionError::conflict(
                    "async question belongs to another session or journal",
                ));
            }
            Self::admit_action(owner, client)
        };
        check_target(owner)?;
        let matches = |op: &Operation| {
            op.question == request.target.question
                && op.operation_id == request.operation_id
                && op.action == request.action
                && op.origin.as_deref() == origin
        };
        let receipt = |op: &Operation, seq| {
            if matches(op) {
                Ok(op.receipt(seq))
            } else {
                Err(SessionError::conflict(
                    "operation ID belongs to a different async question action",
                ))
            }
        };
        if let Some((op, seq)) = owner.state.view.async_operation(&request.operation_id) {
            return receipt(op, seq).map(|receipt| (receipt, false));
        }
        if owner.broken.is_some() {
            if !owner
                .journal
                .pending_first()
                .as_ref()
                .and_then(as_operation)
                .is_some_and(|op| matches(&op))
            {
                return Err(check_loaded(owner).expect_err("broken session"));
            }
            self.repair_storage_pending(owner)?;
            check_target(owner)?;
            return owner
                .state
                .view
                .async_operation(&request.operation_id)
                .ok_or_else(|| {
                    SessionError::conflict("async operation did not survive storage repair")
                })
                .and_then(|(op, seq)| receipt(op, seq))
                .map(|receipt| (receipt, false));
        }
        let transfer = if origin.is_some() {
            Self::admit_action(owner, client)?;
            false
        } else {
            self.admit_with_control(owner, client, request.take_control)?
        };
        if let Action::Reply { answers } = &request.action
            && let Some(card) = owner.state.view.async_card(&request.target.question)
            && card.status == aq::Status::Open
        {
            aq::validate_answers(&card.post.questions, answers).map_err(SessionError::invalid)?;
        }
        let op = Operation {
            question: request.target.question.clone(),
            operation_id: request.operation_id.clone(),
            action: request.action.clone(),
            origin: origin.map(str::to_owned),
            input: (!matches!(request.action, Action::Close)).then(new_id),
        };
        let record = Record::Operation(op.clone());
        owner
            .state
            .view
            .check_async_record(&record)
            .map_err(SessionError::conflict)?;
        let result = op.receipt(owner.state.last_seq + 1);
        self.append(owner, aq::EVENT, KEY, json!(record), AppendClass::Normal)?;
        if transfer {
            self.claim_locked(owner, client);
        }
        Ok((result, op.input.is_some()))
    }
}

pub(super) fn as_operation(event: &Value) -> Option<Operation> {
    if event["type"] != aq::EVENT || event[KEY]["kind"] != "operation" {
        return None;
    }
    Operation::deserialize(&event[KEY]).ok()
}

fn posted(id: &str) -> ToolResult {
    ToolResult::text(json!({"status":"posted","question_id":id}).to_string())
}

struct ArgumentBudget(usize);

impl std::io::Write for ArgumentBudget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| std::io::Error::other("arguments too large"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

use serde::Deserialize as _;
