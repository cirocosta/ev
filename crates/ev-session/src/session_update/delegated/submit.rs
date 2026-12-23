use super::{AppendClass, AtomicBool, Result, Session, SessionError, ToolCall, Value, json};
use crate::{Arc, Inner, Input};
use ev_tools::sessions::{Submit, SubmitMode};

impl Session {
    pub(crate) fn delegated_submit(
        &self,
        call: &ToolCall,
        request: &Submit,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let policy = crate::peers::allow_delegated_submit;
        let action = match request.mode {
            SubmitMode::Queue => "Queue text, which may start an idle session",
            SubmitMode::Steer => "Steer only the specified running turn",
        };
        let effect = format!(
            "{action} as attributed assistant input without taking control. Review the exact request:\n{}",
            serde_json::to_string_pretty(request)?
        );
        let source = self.approve_delegated(call, &effect, cancel, policy)?;
        let manager = self.manager()?;
        let input = Input {
            id: source.operation_id("delegated-submit-v1", &request.operation_id)?,
            text: request.text.clone(),
            mode: request.mode.as_str().into(),
            turn: request.turn.as_deref().map(Into::into),
            from: format!(
                "{}{}/{}",
                ev_protocol::INPUT_FROM_DELEGATED_PREFIX,
                source.session,
                source.incarnation
            ),
            ..Input::default()
        };
        let (receipt, start) = self.with_delegated_target(
            &source,
            cancel,
            &manager,
            (
                &request.session,
                super::TargetGuard::Incarnation(&request.incarnation),
            ),
            policy,
            |target, owner| target.write_delegated_input(owner, &input, request),
        )?;
        if let Some(target) = start {
            // Do not start workers while holding either owner lock.
            target.start_turn();
        }
        Ok(receipt)
    }

    fn write_delegated_input(
        self: &Arc<Self>,
        owner: &mut Inner,
        input: &Input,
        request: &Submit,
    ) -> Result<(Value, Option<Arc<Self>>)> {
        let receipt = |owner: &Inner, seq, duplicate| {
            json!({
                "session":request.session,"incarnation":request.incarnation,"operation_id":request.operation_id,
                "input":input.id,"seq":seq,"status":"accepted","duplicate":duplicate,
                "input_state":owner.state.view.input_status(&input.id).map(|(_, state)| state),
            })
        };
        if let Some(done) = crate::input::recorded(owner, input, Some(&request.incarnation), None)?
        {
            // The observed steer turn can be over now. A committed queue
            // head, unlike a steer, may still need its original startup.
            let start = request.mode == SubmitMode::Queue
                && owner
                    .state
                    .queue()
                    .first()
                    .is_some_and(|head| head.id == input.id);
            return Ok((receipt(owner, done.seq, true), start.then(|| self.clone())));
        }
        let uncertain = || {
            (
                json!({"session":request.session,"incarnation":request.incarnation,
            "operation_id":request.operation_id,"input":input.id,"status":"uncertain",
            "message":"storage needs reconciliation; keep the same operation ID and arguments"}),
                None,
            )
        };
        if owner.broken.is_some() || owner.journal.pending() {
            return Ok(uncertain());
        }
        crate::input::check_input_turn(owner, input)?;
        if request.mode == SubmitMode::Steer && owner.cancel.is_none() {
            return Err(SessionError::steer_turn_mismatch());
        }
        match self.append(owner, "input", "input", json!(input), AppendClass::Normal) {
            Ok(()) => {
                self.changed.notify_all();
                Ok((
                    receipt(owner, owner.state.last_seq, false),
                    (request.mode == SubmitMode::Queue).then(|| self.clone()),
                ))
            }
            Err(_) if owner.broken.is_some() => Ok(uncertain()),
            Err(error) => Err(error),
        }
    }
}
