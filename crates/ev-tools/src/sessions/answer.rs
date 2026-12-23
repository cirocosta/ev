//! Typed arguments for an exact blocking or async question answer.
use crate::{Result, ToolError};
use ev_protocol::peer::valid_session;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnswerReply {
    pub options: Vec<usize>,
    pub text: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionAnswer {
    pub session: String,
    pub incarnation: String,
    pub operation_id: String,
    pub turn: String,
    pub question: String,
    pub answers: Vec<AnswerReply>,
}

pub fn parse_answer(value: &Value) -> Result<SessionAnswer> {
    let request: SessionAnswer = crate::decode(value)?;
    if ![
        &request.session,
        &request.incarnation,
        &request.operation_id,
        &request.turn,
        &request.question,
    ]
    .into_iter()
    .all(|id| valid_session(id))
    {
        return Err(ToolError("session, incarnation, operation_id, turn and question require 32 lowercase hex characters".into()));
    }
    if !(1..=4).contains(&request.answers.len())
        || request.answers.iter().any(|reply| {
            reply.text.chars().count() > MAX_TEXT
                || reply.options.len() > 5
                || reply.options.iter().any(|&index| index >= 5)
                || reply.options.iter().copied().collect::<BTreeSet<_>>().len()
                    != reply.options.len()
        })
    {
        return Err(ToolError(
            "answers need one to four bounded structured replies with distinct option indexes"
                .into(),
        ));
    }
    Ok(request)
}

/// The discriminator prevents a blocking answer from being interpreted as a card reply.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AsyncCardAnswer {
    AsyncCard {
        target: ev_protocol::async_question::Target,
        operation_id: String,
        allow_start: bool,
        answers: Vec<AnswerReply>,
    },
}

pub fn parse_async_card_answer(value: &Value) -> Result<AsyncCardAnswer> {
    let request: AsyncCardAnswer = crate::decode(value)?;
    let AsyncCardAnswer::AsyncCard {
        target,
        operation_id,
        allow_start,
        answers,
    } = &request;
    if ![
        &target.session,
        &target.lineage,
        &target.question,
        operation_id,
    ]
    .into_iter()
    .all(|id| valid_session(id))
        || !allow_start
        || !(1..=4).contains(&answers.len())
        || answers.iter().any(|reply| {
            reply.text.chars().count() > MAX_TEXT
                || reply.options.len() > 5
                || reply.options.iter().any(|&index| index >= 5)
                || reply.options.iter().copied().collect::<BTreeSet<_>>().len()
                    != reply.options.len()
        })
    {
        return Err(ToolError(
            "async card replies need an exact target, operation ID, structured answers and allow_start: true".into(),
        ));
    }
    Ok(request)
}

pub const ANSWER: &str = "session_answer";
/// The approval shows the question beside the answer and is at most 4 KiB.
const MAX_TEXT: usize = 500;

pub(super) fn definition() -> ev_protocol::model::ToolSpec {
    use serde_json::json;
    let id = json!({"type":"string","pattern":"^[0-9a-f]{32}$"});
    let answers = json!({"type":"array","minItems":1,"maxItems":4,"items":{"type":"object","additionalProperties":false,"required":["options","text"],"properties":{"options":{"type":"array","maxItems":5,"items":{"type":"integer","minimum":0,"maximum":4}},"text":{"type":"string","maxLength":MAX_TEXT}}}});
    ev_protocol::model::ToolSpec {
        name: ANSWER.into(),
        description: "Propose an answer to one exact blocking question or async card in a loaded local session. Standing assistant only; approval required, and the approval, with the question, must fit 4 KiB. An async reply may start an idle session. Never use this to decide tool approvals or grant authorization.".into(),
        parameters: json!({"type":"object","oneOf":[
            {"type":"object","additionalProperties":false,
             "required":["session","incarnation","operation_id","turn","question","answers"],
             "properties":{"session":id,"incarnation":id,"operation_id":id,"turn":id,"question":id,"answers":answers}},
            {"type":"object","additionalProperties":false,
             "required":["kind","target","operation_id","allow_start","answers"],
             "properties":{"kind":{"type":"string","enum":["async_card"]},"operation_id":id,
                 "allow_start":{"type":"boolean","enum":[true]},"answers":answers,
                 "target":{"type":"object","additionalProperties":false,
                     "required":["owner","session","lineage","question"],
                     "properties":{"session":id,"lineage":id,"question":id,"owner":{
                         "type":"object","additionalProperties":false,"required":["server_id","account_id"],
                         "properties":{"server_id":id,"account_id":id}}}}}}
        ]}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request() -> Value {
        json!({"session":"a".repeat(32),"incarnation":"b".repeat(32),"operation_id":"c".repeat(32),"turn":"d".repeat(32),"question":"e".repeat(32),"answers":[{"options":[0],"text":""}]})
    }

    #[test]
    fn async_card_is_distinct_and_cannot_encode_approval() {
        let mut card = json!({"kind":"async_card","target":{"owner":{"server_id":"a".repeat(32),"account_id":"b".repeat(32)},"session":"c".repeat(32),"lineage":"d".repeat(32),"question":"e".repeat(32)},"operation_id":"f".repeat(32),"allow_start":true,"answers":[{"options":[],"text":"yes"}]});
        assert!(parse_async_card_answer(&card).is_ok());
        assert!(parse_answer(&card).is_err());
        assert!(parse_async_card_answer(&request()).is_err());
        card["allow_start"] = json!(false);
        assert!(parse_async_card_answer(&card).is_err());
        card["allow_start"] = json!(true);
        card["approval"] = json!(true);
        assert!(parse_async_card_answer(&card).is_err());
    }

    #[test]
    fn exact_target_and_structured_answers_only() {
        assert!(parse_answer(&request()).is_ok());
        for field in ["session", "incarnation", "operation_id", "turn", "question"] {
            let mut value = request();
            value[field] = json!("A".repeat(32));
            assert!(parse_answer(&value).is_err(), "{field}");
        }
        for field in ["machine", "approval", "text", "reason"] {
            let mut value = request();
            value[field] = json!("x");
            assert!(parse_answer(&value).is_err(), "{field}");
        }
        for answers in [
            json!([]),
            json!([{"options":[0,0],"text":""}]),
            json!([{"options":[5],"text":""}]),
            json!([{"options":[],"text":"x".repeat(MAX_TEXT + 1)}]),
            json!([{"options":[],"text":"","approval":true}]),
        ] {
            let mut value = request();
            value["answers"] = answers;
            assert!(parse_answer(&value).is_err());
        }
    }
}
