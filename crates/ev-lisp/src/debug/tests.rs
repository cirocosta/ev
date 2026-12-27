use super::*;
use crate::record::Recorder;
use crate::{Data, Limits};

const LEDGER: &str = r#"(defn total (rows)
  (sum row rows (get row "cents")))
(let reply (call "read_file" {"path": "ledger.json"})
     rows (get reply "data")
     paid (filter row rows (= (get row "status") "paid"))
     {"paid": (len paid)
      "cents": (total paid)})"#;

struct Ledger;
impl Host for Ledger {
    fn can_defer(&mut self, name: &str) -> Result<bool, String> {
        Ok(name == "read_file")
    }
    fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
        Ok(Reply {
            text: String::new(),
            data: Data::Json(
                r#"[{"status":"paid","cents":120},{"status":"open","cents":900},{"status":"paid","cents":35}]"#
                    .into(),
            ),
        })
    }
}

/// Runs the program once against `host` and returns what it read.
fn recorded(source: &str, host: &mut dyn Host) -> Replay {
    let program = Program::compile(source, &Limits::default()).unwrap();
    let mut log = Vec::new();
    let mut recorder = Recorder::new(host, &mut log).unwrap();
    let _ = program.run(&mut recorder, &RUNNING);
    Replay::parse(std::str::from_utf8(&log).unwrap()).unwrap()
}

fn session(source: &str, host: &mut dyn Host, commands: &[&str]) -> String {
    let recording = recorded(source, host);
    let program = Program::compile(source, &Limits::default()).unwrap();
    let mut debugger = Debugger::new(source, &program, recording);
    let mut out = String::new();
    for command in commands {
        let reply = debugger.command(command).unwrap();
        let _ = writeln!(out, "(ev-lisp) {command}\n{reply}");
    }
    out
}

/// Compares a session with its transcript under `transcripts/`, which pins
/// the debugger's output. `EV_LISP_BLESS=1` rewrites the transcript.
fn transcript(name: &str, source: &str, commands: &[&str]) {
    let actual = session(source, &mut Ledger, commands);
    let path = format!(
        "{}/src/debug/transcripts/{name}.txt",
        env!("CARGO_MANIFEST_DIR")
    );
    if std::env::var_os("EV_LISP_BLESS").is_some() {
        std::fs::write(&path, &actual).unwrap();
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(actual, expected, "{path}:\n{actual}");
}

#[test]
fn stops_at_a_line_and_steps_over_or_into_forms() {
    transcript(
        "forward",
        LEDGER,
        &[
            "break 5",
            "run",
            // over the whole loop, to the binding it fills.
            "next",
            "next",
            // a step shows what the form it leaves produced.
            "step",
            "finish",
            // into the function, then into its loop.
            "step",
            "step",
            "bt",
            "info locals",
            "p (get row \"cents\")",
            "p (total rows)",
            "info budget",
            // out of the loop and, with nothing left to stop at, the call.
            "finish",
            "list",
        ],
    );
}

#[test]
fn travels_backward_by_replaying_from_the_start() {
    transcript(
        "backward",
        LEDGER,
        &[
            "continue",
            "continue",
            "watch row",
            // the last write of any binding named row: the sum's second item.
            "reverse-continue",
            "p row",
            "reverse-continue",
            "p row",
            "delete 1",
            "reverse-step",
            // back out of the function to its call.
            "reverse-finish",
            // back over the filter loop, not into it.
            "reverse-next",
            "reverse-next",
            "reverse-next",
            "tick 0",
            "reverse-step",
            "reverse-stepi",
        ],
    );
}

#[test]
fn a_failure_keeps_the_state_it_failed_in() {
    transcript(
        "failure",
        "(let rows [{\"n\": 1} {\"m\": 2}]\n  (map row rows (get row \"n\")))",
        &["continue", "p row", "bt", "step", "reverse-step", "p row"],
    );
}

#[test]
fn breakpoints_name_a_line_a_column_or_a_function() {
    transcript(
        "breakpoints",
        LEDGER,
        &[
            "break total",
            "break 5:28",
            "break 99",
            "break nothing",
            "watch nothing",
            "info breakpoints",
            "run",
            "delete 2",
            "continue",
            "delete",
            "info breakpoints",
            // an empty line repeats the command before it.
            "",
            "frobnicate",
        ],
    );
}

#[test]
fn recursion_shows_each_call_and_a_watched_parameter() {
    transcript(
        "recursion",
        "(defn fact (n)\n  (if (<= n 1)\n      1\n      (* n (fact (- n 1)))))\n(fact 3)",
        &[
            "watch n",
            "continue",
            "continue",
            "continue",
            "bt",
            "info budget",
            "finish",
            "finish",
            "continue",
            "reverse-continue",
            "bt",
        ],
    );
}

#[test]
fn print_reads_values_without_reaching_the_host() {
    let out = session(
        LEDGER,
        &mut Ledger,
        &[
            "break 6",
            "run",
            "p (call \"read_file\" {})",
            "p (len rows",
            "p nothing",
            "p (resolve (defer \"read_file\" {}))",
            "info budget",
        ],
    );
    assert!(out.contains("print does not call tools"), "{out}");
    // a dropped closer reads as it does in a program.
    assert!(out.contains("(ev-lisp) p (len rows\n3\n"), "{out}");
    assert!(out.contains("unknown variable nothing"), "{out}");
    assert!(out.contains("defer supports only"), "{out}");
    // printing spends nothing of the run's budget.
    assert!(out.contains("calls 1 of 32"), "{out}");
}

/// Programs with loops, calls, recursion, deferred reads and a failure.
const PROGRAMS: &[&str] = &[
    LEDGER,
    "(defn fib (n) (if (< n 2) n (+ (fib (- n 1)) (fib (- n 2))))) (fib 9)",
    r#"(reduce seen {} w ["a" "b" "a"] (assoc seen w (+ (get-or seen w 0) 1)))"#,
    r#"(let groups (group-by r [{"k":"a"} {"k":"b"} {"k":"a"}] (get r "k")) (map k (keys groups) [k (len (get groups k))]))"#,
    "(sort-by x [3 1 2] (- x))",
    r#"(let a (try-call "read_file" {"path":"x"}) (if (and (get a "ok") (> (len (get a "data")) 1)) "many" "few"))"#,
    "(map x [1 2 0] (/ 6 x))",
];

/// Every tick's position is the same however the debugger reaches it, and
/// the run ends as a plain run does.
#[test]
fn stepping_and_travelling_agree_with_a_plain_run() {
    for source in PROGRAMS {
        let program = Program::compile(source, &Limits::default()).unwrap();
        let plain = program
            .run(&mut Ledger, &RUNNING)
            .map_err(|error| error.to_string());
        let mut debugger = Debugger::new(source, &program, recorded(source, &mut Ledger));
        let mut positions = vec![debugger.command("tick").unwrap()];
        while debugger.outcome().is_none() {
            positions.push(debugger.command("stepi").unwrap());
        }
        let stepped = debugger
            .outcome()
            .unwrap()
            .map(str::to_owned)
            .map_err(str::to_owned);
        assert_eq!(stepped, plain, "{source}");
        let end = debugger.tick();
        // backward one op at a time reaches each position again.
        for tick in (0..end).rev() {
            let back = debugger.command("reverse-stepi").unwrap();
            assert_eq!(debugger.tick(), tick, "{source}");
            assert_eq!(
                strip_produced(&positions[usize::try_from(tick).unwrap()]),
                back,
                "{source} at {tick}"
            );
        }
        // and so does a jump from anywhere, forward or backward.
        for tick in [end / 2, 1.min(end), end, end / 3] {
            let there = debugger.command(&format!("tick {tick}")).unwrap();
            let via_steps = strip_produced(&positions[usize::try_from(tick).unwrap()]);
            if tick < end {
                assert_eq!(via_steps, there, "{source} at {tick}");
            }
        }
        debugger.command("continue").unwrap();
        let again = debugger
            .outcome()
            .unwrap()
            .map(str::to_owned)
            .map_err(str::to_owned);
        assert_eq!(again, plain, "{source}");
    }
}

/// A forward step's reply without the value the left form produced.
fn strip_produced(reply: &str) -> &str {
    match reply.strip_prefix("=> ") {
        Some(rest) => rest.split_once('\n').map_or("", |(_, position)| position),
        None => reply,
    }
}
