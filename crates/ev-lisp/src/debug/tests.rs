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

/// Answers every call and try with the ledger, and a deferred read with
/// the path it asked for.
struct Ledger;
impl Host for Ledger {
    fn can_defer(&mut self, name: &str, _from_call: bool) -> Result<bool, String> {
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
    fn try_call(&mut self, name: &str, arguments: &str) -> Result<Result<Reply, String>, String> {
        Ok(if arguments.contains("missing") {
            Err(format!("{name} failed: no such file"))
        } else {
            self.call(name, arguments)
        })
    }
    fn resolve(&mut self, calls: &[DeferredCall], _: usize) -> Result<Vec<ResolvedReply>, String> {
        Ok(calls
            .iter()
            .map(|call| ResolvedReply {
                recipe: call.recipe,
                reply: Reply {
                    text: call.arguments.clone(),
                    data: Data::FromText,
                },
            })
            .collect())
    }
}

fn limits() -> Limits {
    Limits::default()
}

/// Runs the program once against `host` and returns what it read.
fn recorded(source: &str, host: &mut dyn Host) -> Replay {
    let program = Program::compile(source, &limits()).unwrap();
    let mut log = Vec::new();
    let mut recorder = Recorder::new(host, &mut log).unwrap();
    let _ = program.run(&mut recorder, &RUNNING);
    Replay::parse(std::str::from_utf8(&log).unwrap()).unwrap()
}

fn session(source: &str, host: &mut dyn Host, commands: &[&str]) -> String {
    let recording = recorded(source, host);
    let program = Program::compile(source, &limits()).unwrap();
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
    if std::env::var("EV_LISP_BLESS").as_deref() == Ok("1") {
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

#[test]
fn early_release_is_not_reported_as_null() {
    let source = r#"(defn add (o k) (assoc o k 1)) (reduce a {} k ["x"] (add a k))"#;
    let program = Program::compile(source, &limits()).unwrap();
    let mut debugger = Debugger::new(source, &program, recorded(source, &mut Ledger));
    while program.ops[debugger.machine.pc] != Op::Return {
        debugger.command("si").unwrap();
    }
    assert_eq!(
        debugger.command("info locals").unwrap(),
        "o = <released>\nk = <released>"
    );
    assert_eq!(
        debugger.command("p (len o)").unwrap(),
        "variable was released before this stop"
    );
    assert_eq!(debugger.command("p (if true null o)").unwrap(), "null");
    debugger.command("rsi").unwrap();
    assert_eq!(debugger.command("p o").unwrap(), "{}");
    debugger.command("si").unwrap(); // return is next
    debugger.command("si").unwrap(); // store in the caller is next
    assert!(
        debugger
            .command("info locals")
            .unwrap()
            .contains("a = <released>")
    );
    debugger.command("si").unwrap();
    assert_eq!(debugger.command("p a").unwrap(), r#"{"x":1}"#);
}

/// A refusal must leave the debugger at the operation's original stop,
/// not at its partially consumed operands or a released local.
fn check_release_refusal(
    source: &str,
    limits: &Limits,
    is_refused: impl Fn(Op) -> bool,
    expected: &str,
    old_local: &str,
) {
    let program = Program::compile(source, limits).unwrap();
    // No tool replies: these programs use only pure local values.
    let mut log = Vec::new();
    let _ = Recorder::new(&mut Inert, &mut log).unwrap();
    let recording = Replay::parse(std::str::from_utf8(&log).unwrap()).unwrap();
    let mut debugger = Debugger::new(source, &program, recording);
    for _ in 0..10_000 {
        if is_refused(program.ops[debugger.machine.pc]) {
            break;
        }
        let reply = debugger.command("si").unwrap();
        assert!(matches!(debugger.state, State::Paused), "{reply}");
    }
    assert!(is_refused(program.ops[debugger.machine.pc]));
    let before = ["info locals", "info budget", "bt"].map(|cmd| debugger.command(cmd).unwrap());
    assert!(before[0].contains(old_local), "{:?}", before[0]);
    let pc = debugger.machine.pc;
    let tick = debugger.tick;
    let failure = debugger.command("si").unwrap();
    assert!(matches!(debugger.state, State::Failed(_)), "{failure}");
    assert!(failure.contains(expected), "{failure}");
    assert!(!failure.contains("=> "), "{failure}");
    assert_eq!(debugger.machine.pc, pc);
    assert_eq!(debugger.tick, tick);
    assert_eq!(
        ["info locals", "info budget", "bt"].map(|cmd| debugger.command(cmd).unwrap()),
        before
    );
    let stopped = debugger.command("si").unwrap();
    assert!(matches!(debugger.state, State::Failed(_)), "{stopped}");
    assert!(!stopped.contains("=> "), "{stopped}");
}

#[test]
fn release_refusal_restores_debugger_state_for_invalid_assoc() {
    check_release_refusal(
        r#"(reduce a {"a":1} k ["b"] (assoc a 0 2))"#,
        &limits(),
        |op| matches!(op, Op::Assoc(crate::compile::Release::Slot(_))),
        "assoc needs an object and a string key",
        r#"a = {"a":1}"#,
    );
}

#[test]
fn release_refusal_restores_debugger_state_for_assoc_depth() {
    check_release_refusal(
        r#"(defn nest (n) (if (= n 0) 0 [(nest (- n 1))]))
           (defn add (o item) (assoc o "deep" item))
           (add {"a":1} (nest 128))"#,
        &limits(),
        |op| matches!(op, Op::Assoc(crate::compile::Release::Window)),
        "values nest deeper than 128 levels",
        r#"o = {"a":1}"#,
    );
}

#[test]
fn release_refusal_restores_debugger_state_for_assoc_value_budget() {
    let mut limits = limits();
    limits.values = 2;
    check_release_refusal(
        r#"(defn add (o) (assoc o "b" 2)) (add {"a":1})"#,
        &limits,
        |op| matches!(op, Op::Assoc(crate::compile::Release::Window)),
        "program exceeds 2 values",
        r#"o = {"a":1}"#,
    );
}

#[test]
fn release_refusal_restores_debugger_state_for_call_frame_limit() {
    let mut limits = limits();
    limits.frames = 0;
    check_release_refusal(
        r#"(defn same (o) o) (reduce a {"a":1} k ["b"] (same a))"#,
        &limits,
        |op| matches!(op, Op::InvokeStore(..)),
        "calls nest too deep",
        r#"a = {"a":1}"#,
    );
}

/// Programs with loops, calls, recursion, tries that succeed and fail,
/// deferred reads, and a failure.
const PROGRAMS: &[&str] = &[
    LEDGER,
    "(defn fib (n) (if (< n 2) n (+ (fib (- n 1)) (fib (- n 2))))) (fib 9)",
    r#"(reduce seen {} w ["a" "b" "a"] (assoc seen w (+ (get-or seen w 0) 1)))"#,
    r#"(let groups (group-by r [{"k":"a"} {"k":"b"} {"k":"a"}] (get r "k")) (map k (keys groups) [k (len (get groups k))]))"#,
    "(sort-by x [3 1 2] (- x))",
    r#"(let a (try-call "read_file" {"path":"x"}) (if (and (get a "ok") (> (len (get a "data")) 1)) "many" "few"))"#,
    r#"(map path ["x" "missing"] (get (try-call "read_file" {"path": path}) "ok"))"#,
    r#"(let replies (resolve (map path ["a" "b"] (defer "read_file" {"path": path}))) (map reply replies (get reply "data" "path")))"#,
    "(map x [1 2 0] (/ 6 x))",
];

/// Every tick's position is the same however the debugger reaches it, and
/// the run ends as a plain run does.
#[test]
fn stepping_and_travelling_agree_with_a_plain_run() {
    for source in PROGRAMS {
        let program = Program::compile(source, &limits()).unwrap();
        let plain = program
            .run(&mut Ledger, &RUNNING)
            .map_err(|error| error.to_string());
        // only the last program fails: the others reach their tries and reads.
        assert_eq!(plain.is_err(), source.contains("(/ 6 x)"), "{plain:?}");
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

#[test]
fn a_breakpoint_place_outside_the_source_names_no_form() {
    let out = session(
        "(do\n  (+ 1 2))",
        &mut Ledger,
        &[
            "break 0",
            "break 0:1",
            "break 1:0",
            // past the end of line 1, which must not reach into line 2.
            "break 1:7",
            "break 2:99",
            "break 4294967295:4294967295",
            "break 2:3",
            "info breakpoints",
        ],
    );
    assert_eq!(out.matches("no form to stop at").count(), 6, "{out}");
    assert!(
        out.contains("(ev-lisp) break 2:3\nbreakpoint 1 at line 2, column 3\n"),
        "{out}"
    );
    assert!(out.ends_with("1  break at line 2, column 3\n"), "{out}");
}

#[test]
fn run_and_start_stop_at_the_first_op_when_a_stop_is_there() {
    // the program's first op is the call, and its function holds no form.
    let out = session(
        "(defn answer () 42)\n(answer)",
        &mut Ledger,
        &["break 2", "run", "continue", "delete", "start", "step"],
    );
    assert!(
        out.contains("(ev-lisp) run\nbreakpoint 1\ntick 0, line 2, column 1\n"),
        "{out}"
    );
    assert!(
        out.contains("(ev-lisp) start\ntick 0, line 2, column 1\n"),
        "{out}"
    );
    assert_eq!(out.matches("the program finished: 42").count(), 2, "{out}");
}

#[test]
fn a_failure_leaves_the_state_before_the_form_that_failed() {
    // assoc gives up its object before it checks the key.
    let out = session(
        r#"(reduce acc {"original": 1} x [1] (assoc acc x 2))"#,
        &mut Ledger,
        &["continue", "p acc", "info locals"],
    );
    assert!(out.contains("(ev-lisp) p acc\n{\"original\":1}\n"), "{out}");
    assert!(out.contains("acc = {\"original\":1}"), "{out}");
    // a loop's end closes the loop before it sorts.
    let out = session(
        r#"(sort-by x [1 "two"] x)"#,
        &mut Ledger,
        &["continue", "bt", "reverse-finish"],
    );
    assert!(out.contains("#0  sort-by x"), "{out}");
    assert!(!out.contains("not inside a loop or a call"), "{out}");
}

#[test]
fn a_failure_with_recorded_calls_left_names_them() {
    let recording = recorded(r#"(do (call "a" {}) (call "b" {}))"#, &mut Ledger);
    let source = r#"(do (call "a" {}) (/ 1 0))"#;
    let program = Program::compile(source, &limits()).unwrap();
    let mut debugger = Debugger::new(source, &program, recording);
    let out = debugger.command("continue").unwrap();
    assert!(out.contains("division by zero"), "{out}");
    assert!(
        out.contains("the recording has 1 more events: it was made by another program"),
        "{out}"
    );
}

#[test]
fn a_failure_at_the_first_op_is_shown_like_any_other() {
    // the list cannot be paid for, so the program's first op fails.
    let source = "(list)";
    let limits = Limits {
        values: 0,
        ..Limits::default()
    };
    let program = Program::compile(source, &limits).unwrap();
    let mut debugger = Debugger::new(source, &program, Replay::empty());
    let out = debugger.command("continue").unwrap();
    assert!(
        out.starts_with("tick 0: the program failed: line 1, column 1: program exceeds 0 values"),
        "{out}"
    );
    assert_eq!(debugger.tick(), 0);
    assert!(debugger.command("bt").unwrap().contains("the program"));
}

#[test]
fn a_result_that_fails_with_recorded_calls_left_names_them() {
    // the changed program makes no call, and its result is not a value.
    let recording = recorded(r#"(call "a" {})"#, &mut Ledger);
    let source = r#""too long""#;
    let limits = Limits {
        output: 1,
        ..Limits::default()
    };
    let program = Program::compile(source, &limits).unwrap();
    let mut debugger = Debugger::new(source, &program, recording);
    let out = debugger.command("continue").unwrap();
    assert!(
        out.contains("the recording has 1 more events: it was made by another program"),
        "{out}"
    );
}

#[test]
fn a_breakpoint_column_that_is_not_a_number_is_refused() {
    let out = session(
        "(+ 1 2)",
        &mut Ledger,
        &[
            "break 1:abc",
            "break 1:",
            "break 1:4294967296",
            "break :1",
            "info breakpoints",
        ],
    );
    assert_eq!(
        out.matches("break takes LINE, LINE:COLUMN, or a function's name")
            .count(),
        4,
        "{out}"
    );
    assert!(out.ends_with("no breakpoints or watches\n"), "{out}");
}

#[test]
fn recorded_map_batches_replay_and_step_at_the_original_call() {
    const SOURCE: &str = r#"(map x ["a" "b"]
  (get (call "fixture-read" {"path":x}) "data" "path"))"#;
    struct Read(bool);
    impl Host for Read {
        fn can_defer(&mut self, name: &str, from_call: bool) -> Result<bool, String> {
            Ok(name == "fixture-read" && from_call)
        }
        fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
            panic!("expected a batch")
        }
        fn resolve(
            &mut self,
            calls: &[DeferredCall],
            _: usize,
        ) -> Result<Vec<ResolvedReply>, String> {
            assert_eq!(calls.len(), 2);
            assert!(calls.iter().all(|call| call.from_call));
            if self.0 {
                return Err("fixture-read failed: no such path".into());
            }
            Ledger.resolve(calls, 0)
        }
    }
    for fail in [false, true] {
        let program = Program::compile(SOURCE, &limits()).unwrap();
        let mut log = Vec::new();
        let mut host = Read(fail);
        let mut recorder = Recorder::new(&mut host, &mut log).unwrap();
        let result = program.run(&mut recorder, &RUNNING);
        let mut replay = Replay::parse(std::str::from_utf8(&log).unwrap()).unwrap();
        assert_eq!(program.run(&mut replay, &RUNNING), result);
        assert_eq!(replay.unused(), 0);
        let mut debugger = Debugger::new(SOURCE, &program, replay.rewound());
        debugger.command("break 2:8").unwrap();
        for _ in 0..2 {
            let out = debugger.command("continue").unwrap();
            assert!(
                out.contains("line 2, column 8") && out.contains("(call"),
                "{out}"
            );
        }
        let stepped = debugger.command("step").unwrap();
        if fail {
            assert_eq!(result.unwrap_err().at, Some((2, 8)));
            assert!(
                stepped.contains("fixture-read failed: no such path"),
                "{stepped}"
            );
        } else {
            assert_eq!(result.unwrap(), r#"["a","b"]"#);
            let end = debugger.command("continue").unwrap();
            assert!(end.contains(r#"["a","b"]"#), "{end}");
        }
    }
}

#[test]
fn a_batched_map_has_one_dispatch_stop() {
    const SOURCE: &str = "(defn batch (rows)\n  (map x rows (call \"fixture-read\" {\"path\":x})))\n(batch [\"a\" \"b\"])";
    struct Batched;
    impl Host for Batched {
        fn can_defer(&mut self, _: &str, from_call: bool) -> Result<bool, String> {
            Ok(from_call)
        }
        fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
            panic!("expected a batch")
        }
        fn resolve(
            &mut self,
            calls: &[DeferredCall],
            _: usize,
        ) -> Result<Vec<ResolvedReply>, String> {
            Ledger.resolve(calls, 0)
        }
    }
    let program = Program::compile(SOURCE, &limits()).unwrap();
    let replay = recorded(SOURCE, &mut Batched);
    let mut debugger = Debugger::new(SOURCE, &program, replay.rewound());
    debugger.command("break batch").unwrap();
    let stopped = debugger.command("continue").unwrap();
    assert!(stopped.contains("line 2, column 3"), "{stopped}");
    let mut debugger = Debugger::new(SOURCE, &program, replay);
    debugger.command("break 2:3").unwrap();
    let stopped = debugger.command("continue").unwrap();
    assert!(stopped.contains("line 2, column 3"), "{stopped}");
    // the map has no value yet: neither read ran.
    let out = debugger.command("step").unwrap();
    assert!(!out.contains("=>"), "{out}");
    let end = debugger.command("continue").unwrap();
    assert!(!end.contains("line 2, column 3"), "{end}");
}
