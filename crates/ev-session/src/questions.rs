use crate::{Result, SessionError};
use ev_protocol::{Answer, Query};
use std::collections::BTreeSet;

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
