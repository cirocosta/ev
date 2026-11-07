use ev_protocol::{Query, Reply};

const COMMANDS: [&str; 13] = [
    "/new",
    "/resume",
    "/close",
    "/provider",
    "/model",
    "/effort",
    "/fork",
    "/plan",
    "/goal",
    "/voice",
    "/quit",
    "/exit",
    "/help",
];

pub(super) fn approval(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Some(true),
        "" | "n" | "no" => Some(false),
        _ => None,
    }
}

pub(super) fn parse(query: &Query, text: &str) -> Result<Reply, String> {
    // a command typed here must not reach the model as the answer; a path may.
    if let Some(word) = text
        .split(char::is_whitespace)
        .next()
        .filter(|word| COMMANDS.contains(word))
    {
        return Err(format!(
            "{word} is a command; answer first, or start the line with a space to send it as text"
        ));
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
    fn a_command_is_no_reply_unless_a_space_says_it_is_text_but_a_path_is() {
        for text in ["/help me", "/quit now", "/model next", "/close", "/goal x"] {
            assert!(parse(&query(false), text).is_err(), "{text}");
        }
        for text in ["/tmp/notes", "/modelx", "/plan.md", " /model next"] {
            assert_eq!(parse(&query(false), text).unwrap().text, text);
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
