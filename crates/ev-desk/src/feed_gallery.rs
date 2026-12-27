//! Short specimens for inspecting the production conversation feed.
//!
//! The ordering is modeled on recorded ev sessions; the text, files and
//! outputs are fictional. All requests stay on the local staged source.

use std::sync::Arc;

use ev_live::{DirectoryUpdate, SessionStatus, SyntheticTerminals};
use serde_json::{Value, json};

use crate::app::Setup;
use crate::staged::{self, Staged};
use crate::staged_feed::Journal;

struct Specimen {
    title: &'static str,
    status: SessionStatus,
    journal: fn(Journal) -> Journal,
}

const SPECIMENS: [Specimen; 5] = [
    Specimen {
        title: "Review",
        status: SessionStatus::Idle,
        journal: review,
    },
    Specimen {
        title: "Edit & test",
        status: SessionStatus::Idle,
        journal: edits,
    },
    Specimen {
        title: "Running",
        status: SessionStatus::Running,
        journal: running,
    },
    Specimen {
        title: "Steered",
        status: SessionStatus::Idle,
        journal: steered,
    },
    Specimen {
        title: "Prose",
        status: SessionStatus::Idle,
        journal: prose,
    },
];

pub(crate) fn setup() -> Setup {
    let machine = "preview";
    let mut sessions = Vec::with_capacity(SPECIMENS.len());
    let mut journals = std::collections::HashMap::with_capacity(SPECIMENS.len());
    for (at, scene) in SPECIMENS.iter().enumerate() {
        let id = format!("{:032x}", at + 1);
        let mut log = Journal::new(json!({"id": id, "incarnation": "feed-gallery"}));
        log.push(0, "meta", json!({"title": scene.title}));
        let log = (scene.journal)(log);
        let (id, events) = staged::read(&log.text());
        let mut summary = staged::summary(
            machine,
            &id,
            scene.title,
            scene.status,
            crate::showcase::NOW_MS,
        );
        summary.cwd = "/w".into();
        sessions.push(summary);
        journals.insert(id, events);
    }
    let open = sessions.iter().map(|row| row.key.clone()).collect();
    let listing = DirectoryUpdate::Listing {
        machine: machine.into(),
        sessions,
    };
    let mut setup = Setup::new(Arc::new(Staged::new(vec![listing], journals)));
    setup.open = open;
    setup.clock = crate::showcase::clock();
    setup.terminals = Some(SyntheticTerminals::new());
    setup
}

fn begin(log: &mut Journal, prompt: &str) {
    log.push(
        1,
        "input",
        json!({"id":"prompt","text":prompt,"mode":"queue"}),
    )
    .push(1, "turn.start", json!({"id":"turn"}))
    .push(
        1,
        "message",
        json!({"role":"user","text":prompt,"input":"prompt"}),
    );
}

fn finish(log: &mut Journal, at: u32, answer: &str) {
    log.push(
        at,
        "message",
        json!({"role":"assistant","phase":"final_answer","text":answer}),
    )
    .push(at + 1, "turn.end", json!({"id":"turn","status":"done"}));
}

fn commentary(log: &mut Journal, at: u32, note: &str, calls: &[Value]) {
    log.push(
        at,
        "message",
        json!({"role":"assistant","phase":"commentary","text":note,"tool_calls":calls}),
    );
}

fn call(id: &str, name: &str, arguments: Value) -> Value {
    Value::Object(serde_json::Map::from_iter([
        ("id".into(), id.into()),
        ("name".into(), name.into()),
        ("arguments".into(), arguments),
    ]))
}

fn result(log: &mut Journal, at: u32, id: &str, content: &str) {
    log.push(
        at,
        "message",
        json!({"role":"tool","tool_call_id":id,"text":content}),
    );
}

fn review(mut log: Journal) -> Journal {
    begin(
        &mut log,
        "Check whether the catalog and map use the same place names.",
    );
    commentary(
        &mut log,
        2,
        "I’ll compare the map labels with the catalog.",
        &[
            call(
                "map",
                "read_file",
                json!({"path":"museum/maps/labels.toml"}),
            ),
            call(
                "catalog",
                "grep_files",
                json!({"query":"North","include":"catalog.md"}),
            ),
        ],
    );
    result(
        &mut log,
        4,
        "map",
        "north = 'North Gallery'\nannex = 'North Annex'",
    );
    result(&mut log, 4, "catalog", "North Gallery · west entrance");
    log.push(5, "thinking", json!({"op":"delta","turn":"turn","segment":"note","delta":"Compare labels against their source."}))
        .push(7, "thinking", json!({"op":"end","turn":"turn","segment":"note","duration_ms":2000,"truncated":false,"interrupted":false}));
    commentary(
        &mut log,
        8,
        "I’ll check whether the annex has its own label in the printed guide.",
        &[],
    );
    log.call(
        9,
        "annex",
        "read_file",
        json!({"path":"museum/print/gallery-guide.md","start_line":42}),
        json!({"text":"North Annex · temporary exhibit"}),
    );
    finish(
        &mut log,
        11,
        "The map and guide agree. The catalog omits the **North Annex**.",
    );
    log
}

fn edits(mut log: Journal) -> Journal {
    const TEST_SCRIPT: &str = r#"check() {
  actual=$(printf '%b' "$3" | sh count.sh) || exit 1
  if [ "$actual" != "$2" ]; then
    echo "Expected $2; got $actual"
    exit 1
  fi
  echo "ok   $1"
}
check 'empty input' 0 ''
check 'mixed input' 2 'north\n\nsouth\n'
check 'whitespace-only input' 0 '  \n'
"#;
    begin(&mut log, "Make the counter ignore whitespace-only lines.");
    for (at, note, edit, check, content, output, code) in [
        (
            2,
            "I’ll add a whitespace-only case and run it.",
            "draft",
            "first",
            TEST_SCRIPT,
            "ok   empty input\nok   mixed input\nExpected 0; got 1",
            1,
        ),
        (
            5,
            "I’ll adjust the match and rerun the checks.",
            "fix",
            "repeat",
            "awk '/[^[:space:]]/ { n++ } END { print n+0 }'",
            "ok   empty input\nok   mixed input\nok   whitespace-only input",
            0,
        ),
    ] {
        commentary(
            &mut log,
            at,
            note,
            &[
                call(
                    edit,
                    "write_file",
                    json!({"path":if code == 0 {"count.sh"} else {"test.sh"},"content":content}),
                ),
                call(check, "shell", json!({"command":"sh ./test.sh"})),
            ],
        );
        result(&mut log, at + 1, edit, "Wrote the file.");
        log.push(
            at + 2,
            "message",
            json!({"role":"tool","tool_call_id":check,"text":output,
            "facts":{"shell":{"id":"","exit_code":code}}}),
        );
    }
    finish(
        &mut log,
        9,
        "All three checks pass. The counter ignores whitespace-only lines.",
    );
    log
}

fn running(mut log: Journal) -> Journal {
    begin(&mut log, "Check the archive index before the import.");
    commentary(
        &mut log,
        2,
        "I’ll read the index configuration before checking the archive.",
        &[call(
            "config",
            "read_file",
            json!({"path":"archive/index.toml"}),
        )],
    );
    result(&mut log, 3, "config", "index = 'catalog.db'");
    commentary(
        &mut log,
        4,
        "I’ll check the archive entries and verify the current index.",
        &[
            call("catalog", "grep_files", json!({"query":"catalog.db"})),
            call("check", "shell", json!({"command":"make check-index"})),
        ],
    );
    result(&mut log, 5, "catalog", "index.toml:1:index = 'catalog.db'");
    log
}

fn steered(mut log: Journal) -> Journal {
    begin(
        &mut log,
        "Check the export before splitting the legacy index.",
    );
    commentary(
        &mut log,
        2,
        "I’ll inspect the export rules and validate the sample index.",
        &[
            call("rules", "read_file", json!({"path":"export/rules.toml"})),
            call("check", "shell", json!({"command":"make check-export"})),
            call("sample", "read_file", json!({"path":"export/sample.csv"})),
        ],
    );
    result(&mut log, 3, "rules", "format = 'csv'");
    let steer = "Don’t migrate it yet. Just report the missing label.";
    log.push(
        4,
        "input",
        json!({"id":"steer","mode":"steer","turn":"turn","text":steer}),
    );
    log.push(
        5,
        "message",
        json!({"role":"tool","tool_call_id":"check","text":"One row lacks a label.",
        "facts":{"shell":{"id":"","exit_code":1}}}),
    );
    log.push(5, "message", json!({"role":"tool","tool_call_id":"sample","text":"skipped because new steering input arrived before this call ran","skipped":true,"failed":true}));
    log.push(
        5,
        "message",
        json!({"role":"user","input":"steer","text":steer}),
    );
    finish(
        &mut log,
        6,
        "One row in the export lacks a label. I didn’t change the index.",
    );
    log
}

fn prose(mut log: Journal) -> Journal {
    begin(
        &mut log,
        "Explain the difference between the original and the preview.",
    );
    commentary(
        &mut log,
        2,
        "The difference matters when the catalog is edited twice.",
        &[],
    );
    finish(
        &mut log,
        3,
        "Use the **original** for editing. The *preview* is a ***read-only snapshot*** of `catalog.db`.",
    );
    log
}
