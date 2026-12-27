//! The programs under `corpus/`: the kind a model writes, each with what
//! its tools answered and what it must return. See `corpus/README.md`.

use std::path::Path;

use super::*;
use crate::debug::Debugger;
use crate::record::Replay;

fn shown(result: Result<String, String>) -> String {
    match result {
        Ok(value) => format!("{value}\n"),
        Err(error) => format!("error: {error}\n"),
    }
}

/// The program's end, however it is run: plainly, in the debugger at full
/// speed, and in the debugger one form at a time.
fn ends(name: &str, source: &str, recording: &Replay) -> String {
    let program = match Program::compile(source, &defaults()) {
        Ok(program) => program,
        Err(error) => {
            assert_eq!(recording.unused(), 0, "{name} calls nothing");
            return shown(Err(error.to_string()));
        }
    };
    let mut replay = recording.rewound();
    let plain = shown(
        program
            .run(&mut replay, &AtomicBool::new(false))
            .map_err(|error| error.to_string()),
    );
    assert_eq!(replay.unused(), 0, "{name} left recorded calls unmade");
    for command in ["continue", "step"] {
        let mut debugger = Debugger::new(source, &program, recording.rewound());
        while debugger.outcome().is_none() {
            debugger.command(command).unwrap();
        }
        let end = debugger.outcome().unwrap();
        assert_eq!(
            shown(end.map(str::to_owned).map_err(str::to_owned)),
            plain,
            "{name} under {command}"
        );
    }
    plain
}

/// `EV_LISP_BLESS=1` rewrites each `.expect` file with what the program
/// gives now; review the diff before keeping it.
#[test]
fn every_corpus_program_ends_as_expected_however_it_is_run() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus");
    let mut names = Vec::new();
    let mut others = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        match path.extension().and_then(|extension| extension.to_str()) {
            Some("lisp") => names.push(path.file_stem().unwrap().to_str().unwrap().to_owned()),
            Some("jsonl" | "expect") => others += 1,
            _ => {}
        }
    }
    names.sort();
    assert!(!names.is_empty(), "no program under {}", dir.display());
    let mut found = 0;
    for name in &names {
        let read =
            |extension: &str| std::fs::read_to_string(dir.join(format!("{name}.{extension}")));
        let recording = match read("jsonl") {
            Ok(text) => {
                found += 1;
                Replay::parse(&text).unwrap_or_else(|error| panic!("{name}.jsonl: {error}"))
            }
            Err(_) => Replay::empty(),
        };
        let actual = ends(name, &read("lisp").unwrap(), &recording);
        if std::env::var_os("EV_LISP_BLESS").is_some() {
            std::fs::write(dir.join(format!("{name}.expect")), &actual).unwrap();
        }
        found += 1;
        assert_eq!(actual, read("expect").unwrap_or_default(), "{name}");
    }
    assert_eq!(
        found, others,
        "a recording or an expectation has no program"
    );
}
