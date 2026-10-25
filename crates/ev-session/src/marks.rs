//! Resolve answer links against the tool results visible to that model call.

use std::collections::{HashMap, HashSet};

use ev_protocol::{MARK_FILE, MARK_REF, Mark};
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use serde_json::Value;

const MAX_REFS: usize = 5;

pub(crate) fn find(answer: &str, messages: &[Value]) -> Vec<Mark> {
    let mut marks = parse(answer);
    let mut refs = 0;
    let mut results = HashMap::new();
    for mark in &mut marks {
        if mark.kind == MARK_REF && mark.invalid.is_empty() {
            refs += 1;
            if refs > MAX_REFS {
                mark.invalid = "over budget".into();
            } else {
                results
                    .entry(mark.reference.as_str())
                    .or_insert_with(|| (false, Vec::new()));
            }
        }
    }
    if !results.is_empty() {
        let mut runs = HashSet::new();
        for message in messages {
            for call in message["tool_calls"].as_array().into_iter().flatten() {
                // run is the default action when a command is given.
                let arguments = &call["arguments"];
                let run = match arguments["action"].as_str() {
                    Some(action) => action == "run",
                    None => arguments["command"].is_string(),
                };
                if call["name"] == "shell"
                    && run
                    && let Some(id) = call["id"].as_str()
                {
                    runs.insert(id);
                }
            }
            if message["role"] != "tool" {
                continue;
            }
            let Some(id) = message["facts"]["shell"]["id"].as_str() else {
                continue;
            };
            let Some((has_run, calls)) = results.get_mut(id) else {
                continue;
            };
            let Some(call) = message["tool_call_id"].as_str().filter(|id| !id.is_empty()) else {
                continue;
            };
            if runs.contains(call) {
                calls.clear();
                *has_run = true;
            } else if !*has_run {
                calls.clear();
            }
            calls.push(call.to_owned());
        }
    }
    let results: HashMap<String, _> = results
        .into_iter()
        .map(|(id, (_, calls))| (id.to_owned(), calls))
        .collect();
    for mark in &mut marks {
        if mark.kind == MARK_REF && mark.invalid.is_empty() {
            mark.calls = results.get(&mark.reference).cloned().unwrap_or_default();
            if mark.calls.is_empty() {
                mark.invalid = "unknown ref".into();
            }
        }
    }
    marks
}

fn parse(source: &str) -> Vec<Mark> {
    let mut marks = Vec::new();
    let mut heading = false;
    let mut pending: Option<Mark> = None;
    for (event, range) in Parser::new_ext(source, Options::ENABLE_STRIKETHROUGH).into_offset_iter()
    {
        match event {
            Event::Start(Tag::Heading { .. }) => heading = true,
            Event::End(TagEnd::Heading(_)) => heading = false,
            Event::Start(Tag::Link {
                link_type: LinkType::Inline,
                dest_url,
                ..
            }) => {
                pending = classify(&dest_url).map(|mut mark| {
                    mark.src = [range.start, range.end];
                    mark.text = [range.end, range.start];
                    if heading && mark.invalid.is_empty() {
                        mark.invalid = "in a heading".into();
                    }
                    mark
                });
            }
            Event::End(TagEnd::Link) => {
                if let Some(mark) = pending.take().filter(|mark| mark.text[0] < mark.text[1]) {
                    marks.push(mark);
                }
            }
            _ => {
                if let Some(mark) = pending.as_mut() {
                    mark.text[0] = mark.text[0].min(range.start);
                    mark.text[1] = mark.text[1].max(range.end);
                }
            }
        }
    }
    marks
}

fn classify(destination: &str) -> Option<Mark> {
    if let Some(reference) = destination.strip_prefix("ev:") {
        let (kind, id) = reference.split_once('/').unwrap_or((reference, ""));
        let mut mark = Mark {
            kind: kind.into(),
            reference: id.into(),
            ..Mark::default()
        };
        if kind != MARK_REF {
            mark.reference.clear();
            mark.invalid = "unsupported kind".into();
        } else if !id
            .strip_prefix("sh")
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        {
            mark.invalid = "unknown ref".into();
        }
        return Some(mark);
    }
    let (name, fragment) = destination.split_once('#').unwrap_or((destination, ""));
    // markdown escapes spaces and the like; validate the path they spell,
    // so an encoded "/" or ".." cannot slip past.
    let decoded = percent_encoding::percent_decode_str(name)
        .decode_utf8()
        .ok()?;
    let name = decoded.as_ref();
    if name.is_empty() || name.starts_with('/') || name.contains([':', '?', '\\', '\0']) {
        return None;
    }
    let mut components = Vec::new();
    for component in name.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            _ => components.push(component),
        }
    }
    let mut mark = Mark {
        kind: MARK_FILE.into(),
        path: components.join("/"),
        ..Mark::default()
    };
    if mark.path.is_empty() {
        mark.path = ".".into();
    }
    if let Some(lines) = fragment.strip_prefix('L') {
        let (first, last) = lines.split_once('-').unwrap_or((lines, ""));
        let last = last.strip_prefix('L').unwrap_or(last);
        if !first.is_empty()
            && first.bytes().all(|b| b.is_ascii_digit())
            && last.bytes().all(|b| b.is_ascii_digit())
            && let Ok(line) = first.parse()
            && let Ok(end_line) = if last.is_empty() { Ok(0) } else { last.parse() }
        {
            mark.line = line;
            mark.end_line = end_line;
        }
    }
    Some(mark)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shell(call: &str, action: &str, id: &str) -> [Value; 2] {
        [
            json!({"role":"assistant","tool_calls":[{"id":call,"name":"shell","arguments":{"action":action,"id":id}}]}),
            json!({"role":"tool","tool_call_id":call,"facts":{"shell":{"id":id}}}),
        ]
    }

    #[test]
    fn offsets_preserve_unicode_emphasis_code_and_titles() {
        let source = "The [suite](ev:ref/sh1) and **[the *fix* `x`](ev:ref/sh2 \"title (with) parens\")** [ü](ev:unsure).";
        let marks = parse(source);
        let spans: Vec<_> = marks
            .iter()
            .map(|mark| {
                (
                    &source[mark.src[0]..mark.src[1]],
                    &source[mark.text[0]..mark.text[1]],
                )
            })
            .collect();
        assert_eq!(
            spans,
            vec![
                ("[suite](ev:ref/sh1)", "suite"),
                (
                    "[the *fix* `x`](ev:ref/sh2 \"title (with) parens\")",
                    "the *fix* `x`"
                ),
                ("[ü](ev:unsure)", "ü")
            ]
        );
        assert_eq!(marks[2].invalid, "unsupported kind");
    }

    #[test]
    fn skips_code_external_paths_and_reference_links() {
        let source = "`[a](ev:ref/sh1)`\n\n```\n[b](ev:ref/sh1)\n```\n\n    [c](ev:ref/sh1)\n\n[web](https://x/a) [up](../x) [abs](/etc/passwd) [fragment](#top) [ref][id]\n\n[id]: ev:ref/sh1\n";
        assert_eq!(parse(source), Vec::<Mark>::new());
    }

    #[test]
    fn file_paths_and_line_ranges_are_normalized() {
        let marks =
            parse("[a](internal/x.rs#L10-L20) [b](./y.rs#L3-4) [c](a/../z.rs) [bad](a/../../x)");
        let paths: Vec<_> = marks
            .iter()
            .map(|m| (m.path.as_str(), m.line, m.end_line))
            .collect();
        assert_eq!(
            paths,
            vec![("internal/x.rs", 10, 20), ("y.rs", 3, 4), ("z.rs", 0, 0)]
        );
    }

    #[test]
    fn escaped_file_links_decode_before_validation() {
        let marks =
            parse("[a](my%20notes.md#L2) [b](%2Fetc/passwd) [c](%2e%2e/x) [d](a%00b) [e](bad%ff)");
        let paths: Vec<_> = marks.iter().map(|m| (m.path.as_str(), m.line)).collect();
        assert_eq!(paths, vec![("my notes.md", 2)]);
    }

    #[test]
    fn references_keep_a_run_that_omits_the_action_with_its_polls() {
        let mut messages = vec![
            json!({"role":"assistant","tool_calls":[{"id":"bare","name":"shell","arguments":{"command":"cargo test"}}]}),
            json!({"role":"tool","tool_call_id":"bare","facts":{"shell":{"id":"sh1"}}}),
        ];
        messages.extend(shell("poll", "poll", "sh1"));
        assert_eq!(
            find("[tests](ev:ref/sh1)", &messages)[0].calls,
            ["bare", "poll"]
        );
    }

    #[test]
    fn headings_bad_references_and_budget_remain_plain_text() {
        let mut answer =
            "# [heading](ev:ref/sh1)\n\n[bad](ev:ref/call_1) [missing](ev:ref) ".to_owned();
        answer.push_str(&"[test](ev:ref/sh1) ".repeat(MAX_REFS + 2));
        let marks = find(&answer, &shell("c1", "run", "sh1"));
        assert_eq!(marks[0].invalid, "in a heading");
        assert_eq!(marks[1].invalid, "unknown ref");
        assert_eq!(marks[2].invalid, "unknown ref");
        for (index, mark) in marks[3..].iter().enumerate() {
            assert_eq!(mark.invalid == "over budget", index >= MAX_REFS);
        }
    }

    #[test]
    fn resolves_latest_run_and_subsequent_polls_after_restart() {
        let messages: Vec<_> = [
            shell("old", "run", "sh1"),
            shell("oldpoll", "poll", "sh1"),
            shell("new", "run", "sh1"),
            shell("newpoll", "poll", "sh1"),
            shell("other", "run", "sh2"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let marks = find("[a](ev:ref/sh1) [b](ev:ref/sh9)", &messages);
        assert_eq!(marks[0].calls, ["new", "newpoll"]);
        assert_eq!(marks[1].invalid, "unknown ref");
    }

    #[test]
    fn compacted_run_resolves_only_latest_visible_poll() {
        let messages: Vec<_> = [shell("poll1", "poll", "sh4"), shell("poll2", "poll", "sh4")]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(find("[a](ev:ref/sh4)", &messages)[0].calls, ["poll2"]);
        assert_eq!(find("[a](ev:ref/sh4)", &[])[0].invalid, "unknown ref");
    }
}
