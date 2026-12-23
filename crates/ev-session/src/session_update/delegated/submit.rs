use super::{
    AppendClass, AtomicBool, Recorded, Result, Session, SessionError, ToolCall, Value, json,
    records, review,
};
use crate::{Arc, Inner, Input, Manager};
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
        let to = |title: &str, _: &[bytes::Bytes]| {
            format!("To {}", review::session(&request.session, title))
        };
        let shown = self.review(&request.session, to);
        let effect = format!(
            "{action} as attributed assistant input without taking control. Review the exact request:\n{shown}\n{}",
            serde_json::to_string_pretty(request)?
        );
        let source = self.approve_delegated(call, &effect, cancel, policy)?;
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
        let manager = self.manager()?;
        let (receipt, start) = self.with_delegated_target(
            &source,
            cancel,
            (
                &request.session,
                super::TargetGuard::Incarnation(&request.incarnation),
            ),
            policy,
            |found| recorded_input(&manager, &input, request, found),
            |target, owner| {
                Self::unchanged(owner, &shown, to)?;
                target.write_delegated_input(owner, &input, request)
            },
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
                    receipt(request, input, Some(owner), owner.state.last_seq, false),
                    (request.mode == SubmitMode::Queue).then(|| self.clone()),
                ))
            }
            Err(_) if owner.broken.is_some() => Ok(uncertain()),
            Err(error) => Err(error),
        }
    }
}

fn receipt(
    request: &Submit,
    input: &Input,
    owner: Option<&Inner>,
    seq: u64,
    duplicate: bool,
) -> Value {
    json!({
        "session":request.session,"incarnation":request.incarnation,"operation_id":request.operation_id,
        "input":input.id,"seq":seq,"status":"accepted","duplicate":duplicate,
        "input_state":owner.and_then(|owner| owner.state.view.input_status(&input.id)).map(|(_, state)| state),
    })
}

type Submitted = (Value, Option<Arc<Session>>);

fn recorded_input(
    manager: &Manager,
    input: &Input,
    request: &Submit,
    found: Recorded<'_>,
) -> Result<Option<Submitted>> {
    let journal = match found {
        Recorded::Unreadable(why) => {
            return Ok(Some((
                json!({"session":request.session,"incarnation":request.incarnation,
                    "operation_id":request.operation_id,"input":input.id,"status":"uncertain",
                    "message":super::unreadable(&why)}),
                None,
            )));
        }
        Recorded::Journal(journal) if journal.is(&request.incarnation) => journal,
        Recorded::Journal(_) => return Ok(None),
    };
    let Some(record) = records(journal.lines, &input.id).find(|record| {
        record["type"] == "input" && record["input"]["id"].as_str() == Some(&input.id)
    }) else {
        return Ok(None);
    };
    crate::input::check_resubmitted_input(&record["input"], input, false)?;
    // The observed steer turn can be over now. A committed queue head,
    // unlike a steer, may still need its original startup, which a
    // controller who has since claimed the target now owns.
    let start = journal
        .owner
        .filter(|owner| {
            request.mode == SubmitMode::Queue
                && owner.controller.is_empty()
                && !owner.ending()
                && owner
                    .state
                    .queue()
                    .first()
                    .is_some_and(|head| head.id == input.id)
        })
        .and_then(|_| manager.loaded(&request.session));
    let seq = record["seq"].as_u64().unwrap_or_default();
    Ok(Some((
        receipt(request, input, journal.owner, seq, true),
        start,
    )))
}
