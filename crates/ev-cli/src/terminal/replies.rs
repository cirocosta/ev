use ev_protocol::{Answer, Query, Reply};

use super::{Recovery, Ui};

impl Ui<'_> {
    pub(super) fn settle_reply(&mut self, answer: &Answer) {
        let Some(pending) = self
            .pending_reply
            .take_if(|p| p.answer.question == answer.question)
        else {
            return;
        };
        // a withdrawn selection only made sense at the question prompt.
        let clear = if answer.reason.is_empty() {
            answer.answers == pending.answer.answers
        } else {
            pending
                .answer
                .answers
                .last()
                .is_some_and(|reply| !reply.options.is_empty())
        };
        // parked drafts can outlive the session that restored them.
        let attempt = std::sync::Arc::downgrade(&pending.answer);
        self.settle_recovery(
            |source| matches!(source, Recovery::Reply(owner) if owner.ptr_eq(&attempt)),
            clear,
        );
        if !clear
            && self.draft.is_empty()
            && let Some(spelling) = pending.draft
        {
            // another answer reached the journal before the request finished.
            self.recover_draft(&spelling);
        }
    }
}

pub(super) fn approval(text: &str) -> Option<bool> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("y") || text.eq_ignore_ascii_case("yes") {
        Some(true)
    } else if text.is_empty() || text.eq_ignore_ascii_case("n") || text.eq_ignore_ascii_case("no") {
        Some(false)
    } else {
        None
    }
}

/// One part of a question as the person reads it.
pub(super) fn prompt(query: &Query, can_answer: bool, columns: u16) -> String {
    let mut lines = vec![query.question.clone()];
    if !query.hint.trim().is_empty() {
        lines.push(query.hint.trim().to_owned());
    }
    for (index, option) in query.options.iter().enumerate() {
        let marker = format!("  {}. ", index + 1);
        let mut line = option.title.clone();
        if option.recommended {
            line.push_str(" (recommended)");
        }
        if !option.description.trim().is_empty() {
            line.push_str(": ");
            line.push_str(option.description.trim());
        }
        let width = usize::from(columns).saturating_sub(3 + marker.len());
        if width < 8 {
            lines.push(format!("{}. {line}", index + 1));
            continue;
        }
        let indent = " ".repeat(marker.len());
        let mut prefix = &marker;
        for part in super::display_text(&line).replace('\t', "    ").split('\n') {
            for row in super::feed::wrap(part, width) {
                lines.push(format!("{prefix}{}", &part[row]));
                prefix = &indent;
            }
        }
    }
    if can_answer && !query.options.is_empty() {
        if query.multiple {
            lines.push("Use 1,2 or answer in words.".into());
        }
        lines.push("=TEXT sends literal text.".into());
    }
    lines.join("\n")
}

pub(super) fn parse(query: &Query, text: &str) -> Result<Reply, String> {
    // a command typed here must not reach the model as the answer; a path may.
    if let Some(word) = text
        .split(char::is_whitespace)
        .next()
        .filter(|word| super::commands::usage(word).is_some())
    {
        return Err(format!(
            "{word} is a command; answer first, or start the line with a space to send it as text"
        ));
    }
    let literal = text.strip_prefix('=').filter(|body| !body.is_empty());
    let body = literal.unwrap_or(text);
    if body.chars().take(4001).count() > 4000 {
        return Err("reply text must contain at most 4000 characters".into());
    }
    if text.trim().is_empty() {
        return Ok(Reply::default());
    }
    let mut fields = text
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|field| !field.is_empty())
        .peekable();
    // recognize the spelling first: overflowing numbers are invalid options,
    // but a number followed by words is still an ordinary text reply.
    let number = |field: &str| {
        let digits = field.strip_prefix(['+', '-']).unwrap_or(field);
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    };
    if literal.is_some() || fields.peek().is_none() || !fields.clone().all(number) {
        return Ok(Reply {
            text: body.into(),
            ..Reply::default()
        });
    }
    let mut options = Vec::new();
    for field in fields {
        let index = field
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|index| *index < query.options.len())
            .ok_or_else(|| format!("pick options 1 to {}, or type =TEXT", query.options.len()))?;
        if options.contains(&index) {
            return Err("pick each option once, or type =TEXT".into());
        }
        options.push(index);
    }
    if options.len() > 1 && !query.multiple {
        return Err("pick one option, or type =TEXT".into());
    }
    Ok(Reply {
        options,
        ..Reply::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn query(multiple: bool) -> Query {
        serde_json::from_value(serde_json::json!({"question":"Choose","multiple":multiple,"options":[{"title":"a"},{"title":"b"}]})).unwrap()
    }
    #[test]
    fn ambiguous_approval_text_is_never_an_implicit_denial() {
        for text in ["implement feature", "maybe", "/model next"] {
            assert_eq!(approval(text), None);
        }
        assert_eq!(approval(" YES "), Some(true));
        assert_eq!(approval(""), Some(false));
    }
    #[test]
    fn replies_allow_blank_words_and_multiple_choices_but_reject_invalid_numbers() {
        assert_eq!(parse(&query(false), "").unwrap(), Reply::default());
        assert_eq!(parse(&query(false), "own words").unwrap().text, "own words");
        assert_eq!(parse(&query(true), "1, 2").unwrap().options, vec![0, 1]);
        for text in ["0", "3", "-1", "1,1"] {
            assert!(parse(&query(true), text).is_err(), "{text}");
        }
        assert!(parse(&query(false), "1 2").is_err());
        assert!(parse(&query(false), &"é".repeat(4001)).is_err());
    }

    #[test]
    fn literal_answers_remove_one_leading_equals_and_keep_the_rest() {
        let query = query(true);
        for (typed, expected) in [
            ("=9090", "9090"),
            ("=1, 2", "1, 2"),
            ("==port", "=port"),
            ("=", "="),
            ("=/close", "/close"),
            ("=  2 ", "  2 "),
            (" =9090", " =9090"),
        ] {
            assert_eq!(
                parse(&query, typed).unwrap(),
                Reply {
                    text: expected.into(),
                    ..Reply::default()
                },
                "{typed:?}"
            );
        }
        let limit = "é".repeat(4000);
        assert_eq!(parse(&query, &format!("={limit}")).unwrap().text, limit);
        assert!(parse(&query, &format!("={limit}é")).is_err());
    }

    #[test]
    fn literal_answers_distinguish_a_comma_from_a_skipped_question() {
        let query = query(false);
        for punctuation in [",", " , , ", ",\n,"] {
            assert_eq!(parse(&query, punctuation).unwrap().text, punctuation);
        }
        assert_eq!(parse(&query, " \t\n").unwrap(), Reply::default());
        assert_eq!(parse(&query, "  +2  ").unwrap().options, [1]);
    }

    #[test]
    fn literal_answers_keep_overflowing_option_numbers_for_correction() {
        let query = query(true);
        let huge = "9".repeat(80);
        for typed in [huge.clone(), format!("1,-{huge}"), "9090".into()] {
            let error = parse(&query, &typed).unwrap_err();
            assert!(
                error.contains("1 to 2") && error.contains("=TEXT"),
                "{error}"
            );
        }
        for text in [format!("{huge} apples"), format!("{huge}x")] {
            assert_eq!(parse(&query, &text).unwrap().text, text);
        }
    }

    #[test]
    fn a_command_is_no_reply_unless_a_space_says_it_is_text_but_a_path_is() {
        for text in [
            "/help me",
            "/quit now",
            "/model next",
            "/close",
            "/goal x",
            "/compact",
        ] {
            assert!(parse(&query(false), text).is_err(), "{text}");
        }
        for text in [
            "/tmp/notes",
            "/modelx",
            "/plan.md",
            " /model next",
            " /compact",
        ] {
            assert_eq!(parse(&query(false), text).unwrap().text, text);
        }
    }

    #[test]
    fn a_question_shows_the_tradeoffs_the_model_wrote_and_nothing_for_blank_ones() {
        let query: Query = serde_json::from_value(serde_json::json!({
            "question": "Which scope?",
            "hint": "  it matters\nsecond line ",
            "multiple": true,
            "options": [
                {"title": "small", "recommended": true, "description": " bounded "},
                {"title": "large", "description": " \n"},
            ],
        }))
        .unwrap();
        assert_eq!(
            prompt(&query, true, 80),
            "Which scope?\nit matters\nsecond line\n  1. small (recommended): bounded\n  2. large\n\
             Use 1,2 or answer in words.\n=TEXT sends literal text."
        );
        let blank = Query {
            question: "Why?".into(),
            hint: " \n".into(),
            ..Query::default()
        };
        assert_eq!(prompt(&blank, true, 80), "Why?");
        assert_eq!(
            prompt(&query, false, 80),
            "Which scope?\nit matters\nsecond line\n  1. small (recommended): bounded\n  2. large"
        );
    }

    #[test]
    fn long_choices_wrap_beneath_the_title_and_keep_literal_text() {
        let mut query = query(false);
        query.options[0].title = "**Hello**".into();
        query.options[0].description = "long choice\n界\u{202e}".into();
        let text = prompt(&query, true, 23);
        assert!(
            text.contains("  1. **Hello**: long\n     choice\n     界\\u{202e}\n  2. b"),
            "{text}"
        );
        assert!(prompt(&query, true, 12).contains("1. **Hello**: long choice"));
    }

    #[test]
    fn numbered_questions_show_one_literal_hint_after_the_options() {
        for multiple in [false, true] {
            let prompt = prompt(&query(multiple), true, 80);
            assert!(prompt.ends_with("\n=TEXT sends literal text."), "{prompt}");
            assert_eq!(prompt.matches("=TEXT").count(), 1);
            assert!(prompt.find("2. b").unwrap() < prompt.find("=TEXT").unwrap());
        }
    }

    #[test]
    fn numbers_inside_free_text_stay_text() {
        for text in ["3 apples", "2 more days", "1 2 3 go"] {
            let reply = parse(&query(false), text).unwrap();
            assert_eq!(reply.text, text);
            assert_eq!(reply.options, Vec::<usize>::new());
        }
    }
}
