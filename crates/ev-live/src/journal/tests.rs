use super::*;
use serde_json::json;
use std::fmt::Write as _;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn read(journal: &str) -> Journal {
    let mut reader = JournalReader::default();
    let mut read = Journal::default();
    read.extend(reader.read(&Bytes::copy_from_slice(journal.as_bytes())));
    read
}

fn lines(events: &[(&str, Value)]) -> String {
    let mut out = String::new();
    for (at, (kind, body)) in events.iter().enumerate() {
        let mut event = json!({"seq":at+1,"time":"2026-12-21T10:00:00Z","type":kind});
        event[kind.replace('.', "_")] = body.clone();
        // writing to a string cannot fail
        let _ = writeln!(out, "{event}");
    }
    out
}

/// Two requests in one turn: a reply that calls a tool, and the answer.
fn two_requests() -> Vec<(&'static str, Value)> {
    vec![
        (
            "session",
            json!({"id":"0123456789abcdef0123456789abcdef","cwd":"/w",
                "settings":{"provider":"codex","model":"m"},
                "skills":[{"name":"release","path":"/s/release/SKILL.md"},{"name":"triage","path":"/s/triage/SKILL.md"}]}),
        ),
        (
            "input",
            json!({"id":"i","text":"count them","mode":"queue"}),
        ),
        ("turn.start", json!({"id":"t"})),
        (
            "message",
            json!({"role":"user","text":"count them","input":"i"}),
        ),
        (
            "prompt",
            json!({"turn":"t","scope":"system","instructions":"be brief","tools":[{"name":"shell"}]}),
        ),
        (
            "message",
            json!({"role":"assistant","text":"I'll count.","tool_calls":[{"id":"c","name":"shell","arguments":{"command":"ls | wc -l"}}],
                "call":{"start":"2026-12-21T10:00:00Z","model":"m","record_end":1,"usage":{"input_tokens":100,"output_tokens":5}}}),
        ),
        (
            "message",
            json!({"role":"tool","tool_call_id":"c","text":"212"}),
        ),
        (
            "message",
            json!({"role":"assistant","text":"212 files.",
                "call":{"start":"2026-12-21T10:00:01Z","model":"m","record_end":3,"usage":{"input_tokens":120,"output_tokens":4}}}),
        ),
        (
            "turn.end",
            json!({"id":"t","status":"done","usage":{"input_tokens":2200,"output_tokens":9}}),
        ),
    ]
}

fn marks(journal: &Journal, request: usize) -> Vec<&'static str> {
    let request = &journal.requests()[request];
    journal
        .lines()
        .iter()
        .map(|line| journal.mark(line, request).word())
        .collect()
}

#[test]
fn every_line_says_what_it_is_to_each_request() {
    let journal = read(&lines(&two_requests()));
    assert_eq!(journal.unsure(), None);
    assert_eq!(
        marks(&journal, 0),
        [
            "partly sent",
            "not sent",
            "not sent",
            "sent",
            "sent",
            "reply",
            "later",
            "later",
            "later"
        ]
    );
    assert_eq!(
        marks(&journal, 1),
        [
            "partly sent",
            "not sent",
            "not sent",
            "sent",
            "sent",
            "sent",
            "sent",
            "reply",
            "later"
        ]
    );
}

#[test]
fn a_request_lists_what_it_had_in_order_and_what_is_new() {
    let journal = read(&lines(&two_requests()));
    let words: Vec<_> = journal
        .items(1)
        .iter()
        .map(|item| {
            let part = &journal.line(item.seq).unwrap().parts[item.part];
            (item.seq, part.label.to_string(), item.new)
        })
        .collect();
    let expected = [
        (5, "System prompt", false),
        (5, "shell", false),
        (4, "You", false),
        (6, "Reply", true),
        (6, "Tool call", true),
        (7, "Tool result", true),
    ];
    assert_eq!(
        words,
        expected.map(|(seq, label, new)| (seq, label.to_owned(), new))
    );
    assert!(journal.items(0).iter().all(|item| item.new));
    let absent = journal.absent(1);
    assert_eq!(absent[0].label, "Skill files not loaded (2)");
    assert_eq!(
        absent[0].note,
        "Not loaded: release, triage. Their names and descriptions are in the system prompt."
    );
}

#[test]
fn a_part_reads_as_its_own_text() {
    let journal = read(&lines(&two_requests()));
    let reply = journal.line(6).unwrap();
    assert_eq!(reply.readable(Some(0)), "I'll count.");
    assert_eq!(reply.readable(Some(1)), "shell\n  command: ls | wc -l");
    assert_eq!(
        reply.readable(None),
        "I'll count.\n\nshell\n  command: ls | wc -l"
    );
    let prompt = journal.line(5).unwrap();
    assert_eq!(prompt.readable(Some(0)), "be brief");
    assert_eq!(prompt.readable(Some(1)), "name: shell");
}

#[test]
fn reasoning_goes_back_only_to_the_model_that_made_it() {
    let mut events = two_requests();
    events[5].1["replay"] = json!({"provider":"codex","model":"m","items":[
        {"type":"reasoning","summary":[],"encrypted_content":"AAAAAAAA"}]});
    let journal = read(&lines(&events));
    let reply = journal.line(6).unwrap();
    assert_eq!(&*reply.parts[0].label, "Reasoning");
    assert_eq!(reply.parts[0].bytes, 8);
    assert_eq!(
        reply.readable(Some(0)),
        "[reasoning] 8 B, sealed: only the provider can read it"
    );
    assert_eq!(reply.readable(Some(1)), "I'll count.");
    let had = |journal: &Journal| journal.items(1).iter().any(|i| (i.seq, i.part) == (6, 0));
    assert!(had(&journal));
    events[7].1["call"]["model"] = json!("another");
    assert!(!had(&read(&lines(&events))));
}

#[test]
fn a_page_that_comes_later_continues_the_same_journal() {
    let whole = lines(&two_requests());
    let all = read(&whole);
    let mut reader = JournalReader::default();
    let mut paged = Journal::default();
    for line in whole.split_inclusive('\n') {
        paged.extend(reader.read(&Bytes::copy_from_slice(line.as_bytes())));
    }
    assert_eq!(reader.after(), 9);
    assert_eq!(paged.lines().len(), all.lines().len());
    assert_eq!(marks(&paged, 1), marks(&all, 1));
    assert_eq!(paged.items(1), all.items(1));
}

#[test]
fn json_adds_only_space_and_names_ciphertext_by_its_length() {
    let stored =
        r#"{"a":1.50,"b":"x\"{,\u00e9","c":[],"d":[{"encrypted_content":"AAAA","e":null}]}"#;
    let shown = pretty(stored, true);
    assert_eq!(
        shown,
        "{\n  \"a\": 1.50,\n  \"b\": \"x\\\"{,\\u00e9\",\n  \"c\": [],\n  \"d\": [\n    {\n      \"encrypted_content\": \"AAAA\",\n      \"e\": null\n    }\n  ]\n}"
    );
    assert!(pretty(stored, false).contains("\"encrypted_content\": (encrypted, 4 B),"));
    assert!(!pretty(stored, false).contains("AAAA"));
}

#[test]
fn an_unknown_line_keeps_its_row_and_the_fold_says_where_it_stopped() {
    let mut events = two_requests();
    events.push(("turn.end", json!({"id":"another","status":"done"})));
    events.push(("something.new", json!({"note":"hello"})));
    let journal = read(&lines(&events));
    assert_eq!(journal.lines().len(), 11);
    assert_eq!(&*journal.lines()[10].kind, "something.new");
    assert_eq!(&*journal.lines()[10].summary, "hello");
    assert_eq!(journal.unsure().unwrap().0, 10);
    assert_eq!(journal.requests().len(), 2, "what was known stays");
}

#[test]
fn every_fixture_has_a_row_for_each_line() {
    for file in std::fs::read_dir(FIXTURES).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|kind| kind != "jsonl") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let journal = read(&text);
        assert_eq!(journal.lines().len(), text.lines().count(), "{path:?}");
        for line in journal.lines() {
            // nothing here may fail on a real line
            let _ = (line.readable(None), line.json(false));
            for part in 0..line.parts.len() {
                let _ = line.readable(Some(part));
            }
        }
        for at in 0..journal.requests().len() {
            let _ = (journal.items(at), journal.absent(at));
        }
    }
}

#[test]
fn each_line_says_its_place_in_a_short_sentence() {
    let journal = read(&lines(&two_requests()));
    let place = |seq, at| journal.place(journal.line(seq).unwrap(), at);
    let status = |seq, at| journal.status(journal.line(seq).unwrap(), at);
    assert_eq!(status(2, 1), "sent as line 4");
    assert_eq!(place(2, 1), "Sent as line 4.");
    assert_eq!(status(6, 0), "reply to #1");
    assert_eq!(place(6, 0), "The model's reply to request 1.");
    assert_eq!(status(1, 1), "partly sent");
    assert_eq!(
        place(1, 1),
        "Partly sent, inside the system prompt at line 5."
    );
    assert_eq!(
        place(5, 0),
        "Sent as the system prompt and tool definitions."
    );
    assert_eq!(
        place(5, 1),
        "Sent as the system prompt and tool definitions. Unchanged since request 1."
    );
    assert_eq!(place(7, 1), "Sent as message 3 of 3.");
    assert_eq!(place(7, 0), "Recorded after request 1 was sent.");
    assert_eq!(place(3, 0), "Not sent. ev keeps it for its own records.");
}

#[test]
fn an_input_that_no_message_delivers_stays_not_sent() {
    let mut events = two_requests();
    events[3].1.as_object_mut().unwrap().remove("input");
    let journal = read(&lines(&events));
    let input = journal.line(2).unwrap();
    assert_eq!(journal.status(input, 1), "not sent");
    assert_eq!(
        journal.place(input, 1),
        "Not sent. No turn has delivered it."
    );
}

#[test]
fn each_tool_is_its_own_part_with_its_own_size() {
    let mut events = two_requests();
    events[4].1["tools"] = json!([
        {"name":"shell","description":"Run a command"},
        {"type":"function","function":{"name":"read","description":"Read a file"}},
    ]);
    let journal = read(&lines(&events));
    let prompt = journal.line(5).unwrap();
    let parts: Vec<_> = prompt
        .parts
        .iter()
        .map(|part| (&*part.label, &*part.detail))
        .collect();
    assert_eq!(
        parts,
        [
            ("System prompt", "be brief"),
            ("shell", "Run a command"),
            ("read", "Read a file")
        ]
    );
    let size = events[4].1["tools"][0].to_string().len();
    assert_eq!(prompt.parts[1].bytes as usize, size);
    assert!(prompt.readable(Some(2)).contains("name: read"));
    assert!(!prompt.readable(Some(2)).contains("shell"));
}

#[test]
fn a_search_looks_in_the_kind_and_the_whole_text_without_case() {
    let journal = read(&lines(&two_requests()));
    let found = |needle: &str| -> Vec<u64> {
        journal
            .lines()
            .iter()
            .filter(|line| line.matches(needle))
            .map(|line| line.seq)
            .collect()
    };
    assert_eq!(found("wc -l"), [6]);
    assert_eq!(found("turn.end"), [9]);
    assert_eq!(found("212 files"), [8]);
    assert_eq!(found("nothing has this"), [0_u64; 0]);
}

#[test]
fn what_a_request_left_out_reads_as_plain_words() {
    let mut events = two_requests();
    // a checkpoint between the two requests stands for the first message
    events.insert(7, ("compact", json!({"summary":"counted","start":1})));
    events[8].1["call"]["images_left_out"] = json!(1);
    events[8].1["call"]
        .as_object_mut()
        .unwrap()
        .remove("record_end");
    let journal = read(&lines(&events));
    assert_eq!(journal.unsure(), None);
    let notes: Vec<_> = journal
        .absent(1)
        .into_iter()
        .map(|absent| (absent.label, absent.note))
        .collect();
    let has = |label: &str, note: &str| notes.contains(&(label.into(), note.into()));
    assert!(
        has(
            "Earlier messages (1)",
            "1 earlier message was not sent. The checkpoint summarizes it."
        ),
        "{notes:?}"
    );
    assert!(
        has(
            "Images left out (1)",
            "The oldest image was left out to fit the image limit."
        ),
        "{notes:?}"
    );
    let first = journal.line(4).unwrap();
    assert_eq!(journal.status(first, 1), "replaced");
    assert_eq!(
        journal.place(first, 1),
        "Not sent. The checkpoint at line 8 summarizes it."
    );
}

#[test]
#[ignore = "a measurement; run it with --release and --nocapture"]
fn times_the_read_of_a_long_journal() {
    const TURNS: usize = 1_000;
    let mut events = vec![("session", json!({"id":"s","cwd":"/w"}))];
    let body = "fn main() { println!(\"A line of output\"); }\n".repeat(100);
    for n in 0..TURNS {
        let (input, turn, call) = (format!("i{n}"), format!("t{n}"), format!("c{n}"));
        let prompt = "Look at the next file, please";
        events.extend([
            ("input", json!({"id":input,"text":prompt,"mode":"queue"})),
            ("turn.start", json!({"id":turn})),
            (
                "message",
                json!({"role":"user","text":prompt,"input":input}),
            ),
            (
                "message",
                json!({"role":"assistant","text":"Next.","tool_calls":[
                {"id":call,"name":"write","arguments":{"path":"src/main.rs","content":body}}]}),
            ),
            (
                "message",
                json!({"role":"tool","tool_call_id":call,"text":body}),
            ),
            ("message", json!({"role":"assistant","text":"Done."})),
            ("turn.end", json!({"id":turn,"status":"done"})),
        ]);
    }
    let bytes = Bytes::from(lines(&events));
    for _ in 0..7 {
        let start = std::time::Instant::now();
        let page = JournalReader::default().read(&bytes);
        eprintln!("{} MB: {:?}", bytes.len() / 1_000_000, start.elapsed());
        assert_eq!(page.lines.len(), events.len());
        assert_eq!(page.unsure, None);
    }
}

#[test]
fn selected_display_bytes_match_the_ordered_items() {
    fn check(journal: &Journal) {
        for at in 0..=journal.requests().len() {
            let items = journal.items(at);
            for seq in journal.lines().iter().map(|line| line.seq) {
                // Transcript resolves the picked sequence through this same lookup.
                let Some(line) = journal.line(seq) else {
                    assert_eq!(journal.display_sent_bytes(at, seq, None), 0);
                    continue;
                };
                for selected in std::iter::once(None)
                    .chain((0..=line.parts.len()).map(Some))
                    .chain(std::iter::once(Some(usize::MAX)))
                {
                    let expected: u64 = items
                        .iter()
                        .filter(|item| {
                            item.seq == line.seq && selected.is_none_or(|part| part == item.part)
                        })
                        .filter_map(|item| line.parts.get(item.part))
                        .map(|part| u64::from(part.bytes))
                        .sum();
                    assert_eq!(
                        journal.display_sent_bytes(at, line.seq, selected),
                        expected,
                        "request {at}, line {}, part {selected:?}",
                        line.seq
                    );
                }
            }
            assert_eq!(journal.display_sent_bytes(at, u64::MAX, None), 0);
        }
    }
    check(&read(&lines(&two_requests())));
    let mut events = two_requests();
    events[5].1["replay"] = json!({"provider":"codex","model":"m","items":[
        {"type":"reasoning","summary":[],"encrypted_content":"AAAAAAAA"}]});
    let same = read(&lines(&events));
    assert_eq!(same.unsure(), None);
    let reasoning = same
        .line(6)
        .unwrap()
        .parts
        .iter()
        .position(|part| &*part.label == REASONING)
        .unwrap();
    assert!(same.display_sent_bytes(1, 6, Some(reasoning)) > 0);
    check(&same);
    events[7].1["call"]["model"] = json!("another");
    let foreign = read(&lines(&events));
    assert_eq!(foreign.unsure(), None);
    assert_eq!(foreign.display_sent_bytes(1, 6, Some(reasoning)), 0);
    check(&foreign);
    let mut events = two_requests();
    events.insert(7, ("compact", json!({"summary":"counted","start":1})));
    events[8].1["call"]
        .as_object_mut()
        .unwrap()
        .remove("record_end");
    let compact = read(&lines(&events));
    assert_eq!(compact.unsure(), None);
    assert_eq!(compact.requests()[1].checkpoint, Some(8));
    check(&compact);
    let mut fixtures = 0;
    for file in std::fs::read_dir(FIXTURES).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|kind| kind == "jsonl") {
            fixtures += 1;
            check(&read(&std::fs::read_to_string(path).unwrap()));
        }
    }

    assert!(fixtures > 0);

    let mut effort = read(&lines(&two_requests()));
    let at = effort.at(4).unwrap();
    effort.lines[at].role = Role::Effort(0);
    effort.lines[at].records = 0..0;
    assert_eq!(
        effort.mark(&effort.lines[at], &effort.requests()[1]),
        Mark::Sent
    );
    assert!(effort.display_sent_bytes(1, 4, None) > 0);
    check(&effort);

    // The display keeps raw rows after a rejected out-of-order sequence.
    // This is a display oracle, not a record-admission or parser change.
    let mut uncertain = lines(&two_requests());
    uncertain.push_str(r#"{"seq":4,"time":"2026-12-21T10:00:00Z","type":"message","message":{"role":"user","text":"duplicate display line"}}"#);
    uncertain.push('\n');
    uncertain.push_str(r#"{"seq":3,"time":"2026-12-21T10:00:00Z","type":"message","message":{"role":"user","text":"out of order display line"}}"#);
    uncertain.push('\n');
    let uncertain = read(&uncertain);
    assert!(uncertain.unsure().is_some());
    check(&uncertain);

    // Independent sources can name the same selected line. The display
    // sum must count repeated item admissions, just as the old list does.
    let mut overlap = read(&lines(&two_requests()));
    let at = overlap.at(4).unwrap();
    overlap.lines[at].parts[0].group = Group::Instructions;
    overlap.requests[1].prompt = Some(4);
    overlap.requests[1].checkpoint = Some(4);
    let bytes = u64::from(overlap.lines[at].parts[0].bytes);
    assert!(bytes > 0);
    assert_eq!(overlap.display_sent_bytes(1, 4, Some(0)), bytes * 3);
    check(&overlap);
}
