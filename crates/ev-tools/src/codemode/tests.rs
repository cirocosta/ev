use super::*;
use std::sync::atomic::AtomicBool;

/// Records each call and answers it with the next reply.
#[derive(Default)]
struct Fake {
    calls: Vec<(String, String)>,
    replies: Vec<Reply>,
}
impl Host for Fake {
    fn call(&mut self, name: &str, arguments: &str) -> std::result::Result<Reply, String> {
        self.calls.push((name.into(), arguments.into()));
        Ok(self.replies.remove(0))
    }
}

fn eval(source: &str, host: &mut dyn Host) -> std::result::Result<String, Error> {
    Program::compile(source, &limits())?.run(host, &AtomicBool::new(false))
}

/// The `lisp` block of a prompt that contains `text`.
fn example<'a>(prompt: &'a str, text: &str) -> &'a str {
    prompt
        .split("```lisp\n")
        .skip(1)
        .map(|block| block.split_once("\n```").unwrap().0)
        .find(|block| block.contains(text))
        .unwrap_or_else(|| panic!("no example contains {text}"))
}

#[test]
fn instruction_examples_match_the_language() {
    let inline = r#"(let a 2 b (+ a 3) {"sum": (+ a b)})"#;
    assert!(DESCRIPTION.contains(inline));
    for (source, result) in [
        (inline, r#"{"sum":7}"#),
        (example(DESCRIPTION, "(defn depth"), "3"),
    ] {
        assert_eq!(eval(source, &mut Fake::default()).unwrap(), result);
    }
    let flat = example(DESCRIPTION, "(defn depth").replace("[1 [2 [3]]]", "[1 2]");
    assert_eq!(eval(&flat, &mut Fake::default()).unwrap(), "1");
    assert_eq!(limits().frames, 1000);
    assert!(DESCRIPTION.contains("1000 nested function calls"));
}

#[test]
fn system_prompt_examples_run() {
    let prompt = include_str!("../../../ev-session/prompts/codemode.md");
    for (text, data, expected) in [
        (
            "ledger.json",
            json!({"content":r#"[{"region":"a","cents":2},{"region":"b","cents":9},{"region":"a","cents":3}]"#}),
            r#"[["b",9],["a",5]]"#,
        ),
        (
            "ledger.csv",
            json!({"rows":[{"value":{"amount":"07"}},{"value":{"amount":"-2"}}]}),
            r#"{"total":5}"#,
        ),
    ] {
        let mut host = Fake {
            replies: vec![Reply {
                text: String::new(),
                data: Data::Value(data),
            }],
            ..Fake::default()
        };
        assert_eq!(eval(example(prompt, text), &mut host).unwrap(), expected);
    }
}

#[test]
fn spec_only_filters_builtin_guidance_for_unavailable_tools() {
    let normal = spec(None);
    let reads = spec_with_tools(None, |_| false);
    for name in ["experiment", "write_file", "edit_file"] {
        assert!(normal.description.contains(name));
        assert!(!reads.description.contains(name));
    }
    assert!(reads.description.contains("read_file"));
    assert_eq!(normal.parameters, reads.parameters);
    let lab = tempfile::tempdir().unwrap();
    let custom = "{{if experiment}}description{{end}}";
    std::fs::write(lab.path().join("codemode-tool.md"), custom).unwrap();
    assert!(
        spec_with_tools(Some(lab.path()), |_| false)
            .description
            .starts_with(custom)
    );
}

#[test]
fn outer_arguments_are_strict() {
    let default = serde_json::json!({"source":"1"});
    assert_eq!(
        arguments(&default),
        Ok(Arguments {
            source: "1",
            attachments: AttachmentPolicy::All
        })
    );
    for (name, policy) in [
        ("all", AttachmentPolicy::All),
        ("last", AttachmentPolicy::Last),
        ("none", AttachmentPolicy::None),
    ] {
        let value = serde_json::json!({"source":"1","attachments":name});
        assert_eq!(
            arguments(&value),
            Ok(Arguments {
                source: "1",
                attachments: policy
            })
        );
    }
    for invalid in [
        serde_json::json!({"source":1}),
        serde_json::json!({"source":"1","x":1}),
        serde_json::json!([]),
        serde_json::json!({"attachments":"none"}),
    ] {
        assert!(arguments(&invalid).is_err());
    }
    for policy in [
        serde_json::json!(null),
        serde_json::json!(false),
        serde_json::json!(1),
        serde_json::json!([]),
        serde_json::json!({}),
        serde_json::json!("Last"),
        serde_json::json!("invalid"),
    ] {
        assert!(arguments(&serde_json::json!({"source":"1","attachments":policy})).is_err());
    }
    assert_eq!(
        spec(None).parameters["properties"]["attachments"]["enum"],
        serde_json::json!(["all", "last", "none"])
    );
}

#[test]
fn advertised_compute_before_write_example_runs() {
    let source = example(DESCRIPTION, "rows.json");
    for (content, expected) in [
        (r#"[{"n":2},{"n":4},{"n":7}]"#, r#"{"count":3,"sum":13}"#),
        ("[]", r#"{"count":0,"sum":0}"#),
        (r#"[{"n":0}]"#, r#"{"count":1,"sum":0}"#),
        (r#"[{"n":-5},{"n":2}]"#, r#"{"count":2,"sum":-3}"#),
    ] {
        let mut host = Fake {
            replies: vec![Reply {
                text: String::new(),
                data: Data::Value(json!({"content":content})),
            }],
            ..Fake::default()
        };
        assert_eq!(
            eval(source, &mut host).unwrap(),
            expected,
            "input: {content}"
        );
        assert_eq!(
            host.calls,
            [("read_file".into(), r#"{"path":"rows.json"}"#.into())]
        );
    }
}

#[test]
fn programs_cannot_reach_session_coordination_tools() {
    // they run in the session, not the tool set, and reach other sessions.
    for tool in crate::sessions::definitions() {
        assert!(FORBIDDEN.contains(&tool.name.as_str()), "{}", tool.name);
    }
}
