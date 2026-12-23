//! Nonblocking questions and their owner-bound operations.
use crate::{OwnerDomain, Query, Reply, is_lower_hex};
use serde::{Deserialize, Serialize};

pub const EVENT: &str = "question.async";
pub const TOOL: &str = "ask_async";
pub const MAX_OUTSTANDING: usize = 8;
pub const MAX_QUESTIONS_BYTES: usize = 32 * 1024;
pub const MAX_ANSWERS_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub owner: OwnerDomain,
    pub session: String,
    pub lineage: String,
    pub question: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Reply { answers: Vec<Reply> },
    Resume { interrupted_input: String },
    Close,
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Reply { .. } => "reply",
            Self::Resume { .. } => "resume",
            Self::Close => "close",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub target: Target,
    pub operation_id: String,
    pub action: Action,
    #[serde(default)]
    pub take_control: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Post {
    pub id: String,
    pub turn: String,
    pub call_id: String,
    pub questions: Vec<Query>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Operation {
    pub question: String,
    pub operation_id: String,
    pub action: Action,
    /// Server-authored source of the reply; absent for human replies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Record {
    Posted(Post),
    Operation(Operation),
    Interrupted { input: String, reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Correlation {
    pub question: String,
    pub answer: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub seq: u64,
    pub question: String,
    pub operation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
}

impl Operation {
    pub fn receipt(&self, seq: u64) -> Receipt {
        Receipt {
            seq,
            question: self.question.clone(),
            operation_id: self.operation_id.clone(),
            input: self.input.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    ReplyQueued,
    /// Answered locally: a user message was journaled, not acknowledged by a provider.
    Journaled,
    DeliveryInterrupted,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub seq: u64,
    pub post: Post,
    pub status: Status,
    pub answer: Option<Receipt>,
    pub answers: Option<Vec<Reply>>,
    pub attempt: Option<String>,
    /// The input was taken, but the turn ended without a successful outcome.
    /// Unlike an untaken attempt, it cannot be safely resumed.
    #[serde(default)]
    pub delivery_uncertain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detail {
    pub target: Target,
    pub card: Card,
}

pub fn validate_questions(questions: &[Query]) -> Result<(), &'static str> {
    if !(1..=4).contains(&questions.len())
        || questions.iter().any(|q| {
            q.question.trim().is_empty()
                || q.question.chars().count() > 500
                || q.hint.chars().count() > 4000
                || !(q.options.is_empty() || (2..=5).contains(&q.options.len()))
                || q.options.iter().any(|o| {
                    o.title.trim().is_empty()
                        || o.title.chars().count() > 100
                        || o.description.chars().count() > 1000
                })
        })
    {
        return Err(
            "ask_async needs one to four bounded questions with zero or two to five options each",
        );
    }
    if serde_json::to_vec(questions)
        .expect("serialize questions")
        .len()
        > MAX_QUESTIONS_BYTES
    {
        return Err("ask_async questions exceed 32 KiB");
    }
    Ok(())
}

pub fn validate_answers(questions: &[Query], answers: &[Reply]) -> Result<(), &'static str> {
    if questions.len() != answers.len()
        || questions.iter().zip(answers).any(|(q, a)| {
            if a.options.is_empty() {
                a.text.trim().is_empty() || a.text.chars().count() > 4000
            } else {
                !a.text.is_empty()
                    || a.options.len() > q.options.len()
                    || (!q.multiple && a.options.len() > 1)
                    || a.options
                        .iter()
                        .enumerate()
                        .any(|(n, i)| *i >= q.options.len() || a.options[..n].contains(i))
            }
        })
    {
        return Err("each question needs nonblank text or valid distinct option indexes");
    }
    if serde_json::to_vec(answers)
        .expect("serialize answers")
        .len()
        > MAX_ANSWERS_BYTES
    {
        return Err("ask_async answers exceed 16 KiB");
    }
    Ok(())
}

pub fn valid_id(id: &str) -> bool {
    is_lower_hex(id, 32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::QueryOption;

    fn query() -> Query {
        Query {
            question: "Who?".into(),
            ..Query::default()
        }
    }

    #[test]
    fn validates_free_text_and_suggested_answers() {
        let q = query();
        assert!(validate_questions(std::slice::from_ref(&q)).is_ok());
        assert!(
            validate_answers(
                std::slice::from_ref(&q),
                &[Reply {
                    text: "readers".into(),
                    ..Reply::default()
                }]
            )
            .is_ok()
        );
        let q = Query {
            options: vec![
                QueryOption {
                    title: "readers".into(),
                    ..Default::default()
                },
                QueryOption {
                    title: "writers".into(),
                    ..Default::default()
                },
            ],
            ..q
        };
        assert!(validate_questions(std::slice::from_ref(&q)).is_ok());
        for options in [vec![0, 1], vec![0, 0], vec![2], vec![]] {
            assert!(
                validate_answers(
                    std::slice::from_ref(&q),
                    &[Reply {
                        options,
                        ..Default::default()
                    }]
                )
                .is_err()
            );
        }
        assert!(
            validate_answers(
                &[q],
                &[Reply {
                    options: vec![1],
                    ..Default::default()
                }]
            )
            .is_ok()
        );
    }

    #[test]
    fn serialized_budgets_include_utf8_and_json_escaping() {
        let mut qs = [query(), query(), query(), query()];
        for q in &mut qs {
            q.hint = "😀".repeat(1900);
        }
        qs[0].hint.push_str("\"".repeat(500).as_str());
        let remaining = MAX_QUESTIONS_BYTES - serde_json::to_vec(&qs).unwrap().len();
        qs[1].hint.push_str(&"a".repeat(remaining));
        assert_eq!(serde_json::to_vec(&qs).unwrap().len(), MAX_QUESTIONS_BYTES);
        assert_eq!(validate_questions(&qs), Ok(()));
        qs[1].hint.push('a');
        assert_eq!(
            validate_questions(&qs),
            Err("ask_async questions exceed 32 KiB")
        );

        let mut answers = std::array::from_fn::<_, 4, _>(|_| Reply {
            text: "😀".repeat(950),
            ..Reply::default()
        });
        answers[0].text.push_str(&"\"".repeat(200));
        let remaining = MAX_ANSWERS_BYTES - serde_json::to_vec(&answers).unwrap().len();
        answers[1].text.push_str(&"a".repeat(remaining));
        assert_eq!(
            serde_json::to_vec(&answers).unwrap().len(),
            MAX_ANSWERS_BYTES
        );
        assert_eq!(validate_answers(&qs, &answers), Ok(()));
        answers[1].text.push('a');
        assert_eq!(
            validate_answers(&qs, &answers),
            Err("ask_async answers exceed 16 KiB")
        );
    }

    #[test]
    fn rejects_oversized_bundles_even_within_character_limits() {
        let q = Query {
            hint: "😀".repeat(4000),
            ..query()
        };
        assert!(validate_questions(&vec![q; 4]).is_err());
        let a = Reply {
            text: "😀".repeat(4000),
            ..Reply::default()
        };
        assert!(validate_answers(&vec![query(); 4], &vec![a; 4]).is_err());
    }
}
