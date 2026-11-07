use ev_protocol::{Query, Reply};

pub(super) fn approval(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Some(true),
        "" | "n" | "no" => Some(false),
        _ => None,
    }
}

pub(super) fn parse(query: &Query, text: &str) -> Result<Reply, String> {
    // a command typed here must not reach the model as the answer; a path may.
    if text.starts_with('/') {
        return Err("a line starting with / is no reply; start it with a space to send it".into());
    }
    if text.chars().take(4001).count() > 4000 {
        return Err("reply text must contain at most 4000 characters".into());
    }
    // only a reply made wholly of numbers picks options; "3 apples" is text.
    let Ok(numbers) = text
        .split(|character: char| character == ',' || character.is_whitespace())
        .filter(|field| !field.is_empty())
        .map(str::parse::<isize>)
        .collect::<Result<Vec<_>, _>>()
    else {
        return Ok(Reply {
            text: text.into(),
            ..Reply::default()
        });
    };
    let mut options = Vec::new();
    for number in numbers {
        let index = usize::try_from(number)
            .ok()
            .and_then(|number| number.checked_sub(1))
            .filter(|index| *index < query.options.len())
            .ok_or_else(|| format!("pick options 1 to {}", query.options.len()))?;
        if options.contains(&index) {
            return Err("an option may be selected only once".into());
        }
        options.push(index);
    }
    if options.len() > 1 && !query.multiple {
        return Err("pick one option".into());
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
    fn a_slash_line_is_no_reply_unless_a_space_says_it_is_text() {
        for text in ["/help", "/quit", "/model next", "/tmp/notes"] {
            assert!(parse(&query(false), text).is_err(), "{text}");
        }
        assert_eq!(
            parse(&query(false), " /tmp/notes").unwrap().text,
            " /tmp/notes"
        );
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
