//! Validate questions and settle blocking answers.

use crate::{AppendClass, Inner, Result, Session, SessionError, Value, input, lock, text};
use ev_protocol::{Answer, Query};
use std::collections::BTreeSet;

impl Session {
    pub fn answer(&self, client: &str, answer: ev_protocol::Answer) -> Result<()> {
        self.answer_with_control(client, answer, false)
    }
    pub fn answer_with_control(
        &self,
        client: &str,
        answer: ev_protocol::Answer,
        take_control: bool,
    ) -> Result<()> {
        self.answer_raw(client, serde_json::to_value(answer)?, take_control)
    }
    pub(super) fn answer_raw(&self, client: &str, answer: Value, take_control: bool) -> Result<()> {
        let mut owner = lock(&self.inner);
        self.answer_locked(&mut owner, client, answer, take_control)
    }

    pub fn answer_guarded(
        &self,
        client: &str,
        answer: ev_protocol::Answer,
        guard: &ev_protocol::command::AnswerGuard,
    ) -> Result<()> {
        self.answer_blocking_locked(
            &mut lock(&self.inner),
            client,
            &guard.expected_incarnation,
            &guard.turn,
            serde_json::to_value(answer)?,
        )
    }

    /// Answer only the blocking question observed on the named turn and incarnation.
    pub(super) fn answer_blocking_locked(
        &self,
        owner: &mut Inner,
        client: &str,
        expected_incarnation: &str,
        turn: &str,
        answer: Value,
    ) -> Result<()> {
        input::check_incarnation(
            owner,
            Some(expected_incarnation),
            "session_incarnation_mismatch",
        )?;
        if turn.is_empty() || owner.state.turn.as_deref() != Some(turn) {
            return Err(SessionError::conflict(
                "the turn changed; reload before answering",
            ));
        }
        let question = text(&answer, "question");
        if question.is_empty()
            || owner.state.question.as_ref().map(|q| text(q, "id")) != Some(question)
        {
            return Err(SessionError::conflict(
                "answer for a question that does not wait",
            ));
        }
        self.answer_locked(owner, client, answer, false)
    }

    fn answer_locked(
        &self,
        owner: &mut Inner,
        client: &str,
        answer: Value,
        take_control: bool,
    ) -> Result<()> {
        let transfer = self.admit_with_control(owner, client, take_control)?;
        let question = text(&answer, "question");
        let matches = |e: &Value| {
            text(e, "type") == "answer"
                && text(&e["answer"], "question") == question
                && e["answer"]["answers"] == answer["answers"]
        };
        if owner.state.question.as_ref().map(|q| text(q, "id")) != Some(question) {
            // a retry of a recorded answer succeeds; question ids are random,
            // so few records mention one.
            if !question.is_empty() && owner.journal.mentioning(question).any(|e| matches(&e)) {
                return Ok(());
            }
            return Err(SessionError::conflict(
                "answer for a question that does not wait",
            ));
        }
        if take_control && owner.broken.is_some() {
            let other_pending = owner.state.approval.is_some();
            return self.repair_blocking_reply(owner, other_pending, matches);
        }
        let queries: Vec<ev_protocol::Query> = serde_json::from_value(
            owner
                .state
                .question
                .as_ref()
                .expect("checked pending question")["questions"]
                .clone(),
        )?;
        let typed: ev_protocol::Answer = serde_json::from_value(answer.clone())?;
        validate_answer(&queries, &typed)?;
        self.append(
            owner,
            "answer",
            "answer",
            answer.clone(),
            AppendClass::Normal,
        )?;
        owner.answer = Some(answer);
        if transfer {
            self.claim_locked(owner, client);
        }
        self.changed.notify_all();
        Ok(())
    }
}

pub(crate) fn validate_queries(queries: &[Query]) -> Result<()> {
    if !(1..=4).contains(&queries.len()) {
        return Err(SessionError::invalid("ask needs one to four questions"));
    }
    for query in queries {
        if query.question.trim().is_empty()
            || query.question.chars().count() > 500
            || query.hint.chars().count() > 4000
            || !(2..=5).contains(&query.options.len())
            || query.options.iter().any(|option| {
                option.title.trim().is_empty()
                    || option.title.chars().count() > 100
                    || option.description.chars().count() > 1000
            })
        {
            return Err(SessionError::invalid(
                "each question needs bounded text and two to five named options",
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_answer(queries: &[Query], answer: &Answer) -> Result<()> {
    if !answer.reason.trim().is_empty() && answer.answers.is_empty() {
        return Ok(());
    }
    if answer.answers.len() != queries.len() || !answer.reason.is_empty() {
        return Err(SessionError::invalid(
            "answer needs one reply per question or a withdrawal reason",
        ));
    }
    for (query, reply) in queries.iter().zip(&answer.answers) {
        let unique: BTreeSet<_> = reply.options.iter().copied().collect();
        if reply.text.chars().count() > 4000
            || unique.len() != reply.options.len()
            || reply
                .options
                .iter()
                .any(|&index| index >= query.options.len())
            || (!query.multiple && reply.options.len() > 1)
        {
            return Err(SessionError::invalid(
                "reply needs valid distinct option indexes and bounded text",
            ));
        }
    }
    Ok(())
}

pub(crate) fn describe(queries: &[Query], answer: &Answer) -> String {
    if answer.reason == ev_protocol::command::DECLINE_REASON {
        return answer.reason.clone();
    }
    if !answer.reason.is_empty() {
        return format!("The questions were withdrawn: {}", answer.reason);
    }
    queries
        .iter()
        .zip(&answer.answers)
        .map(|(query, reply)| format!("{}\n{}", query.question, query.describe(reply)))
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::{QueryOption, Reply};

    #[test]
    fn replies_validate_indexes_cardinality_and_deliberate_empty_skip() {
        let query = Query {
            question: "Choose".into(),
            options: vec![
                QueryOption {
                    title: "First".into(),
                    ..Default::default()
                },
                QueryOption {
                    title: "Second".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        validate_queries(std::slice::from_ref(&query)).unwrap();
        validate_answer(
            std::slice::from_ref(&query),
            &Answer {
                answers: vec![Reply::default()],
                ..Default::default()
            },
        )
        .unwrap();
        for indexes in [vec![2], vec![0, 0], vec![0, 1]] {
            assert!(
                validate_answer(
                    std::slice::from_ref(&query),
                    &Answer {
                        answers: vec![Reply {
                            options: indexes,
                            ..Default::default()
                        }],
                        ..Default::default()
                    }
                )
                .is_err()
            );
        }
        let answer = Answer {
            answers: vec![Reply {
                options: vec![1],
                text: "because it fits".into(),
            }],
            ..Default::default()
        };
        validate_answer(std::slice::from_ref(&query), &answer).unwrap();
        assert_eq!(
            describe(&[query], &answer),
            "Choose\nSecond, because it fits"
        );
    }
}
