use super::*;
use std::fmt::Write as _;
use std::sync::atomic::AtomicBool;

#[derive(Default)]
struct Fake {
    calls: Vec<(String, String)>,
    replies: Vec<std::result::Result<Reply, String>>,
}
impl Host for Fake {
    fn call(&mut self, name: &str, arguments: &str) -> std::result::Result<Reply, String> {
        self.calls.push((name.into(), arguments.into()));
        if self.replies.is_empty() {
            return Ok(Reply::default());
        }
        self.replies.remove(0)
    }
}

fn eval_with(source: &str, limits: &Limits, host: &mut Fake) -> std::result::Result<String, Error> {
    Program::compile(source, limits)?.run(host, &AtomicBool::new(false))
}
fn eval(source: &str) -> std::result::Result<String, Error> {
    eval_with(source, &Limits::default(), &mut Fake::default())
}
fn ok(source: &str) -> String {
    eval(source).unwrap_or_else(|e| panic!("{source}: {e}"))
}
fn err(source: &str) -> String {
    eval(source).expect_err(source).to_string()
}

#[test]
fn literals_and_collections_encode_compact_sorted_json() {
    assert_eq!(ok("42"), "42");
    assert_eq!(ok("-1.5e3"), "-1500");
    assert_eq!(ok("0.1"), "0.1");
    assert_eq!(ok(r#""a\"b\u00e9\n""#), r#""a\"bé\n""#);
    assert_eq!(ok("(list 1 true null \"x\")"), r#"[1,true,null,"x"]"#);
    assert_eq!(ok(r#"(object "b" 1 "a" (list))"#), r#"{"a":[],"b":1}"#);
    assert_eq!(ok(r#"(str "\u0001")"#), r#""\u0001""#);
    assert!(err(r#"(object "a" 1 "a" 2)"#).contains("duplicate object key"));
    assert!(err("(object 1 2)").contains("keys must be strings"));
}

#[test]
fn premature_let_close_explains_body_placement() {
    let error = err("(let x 1 y 2) (+ x y)");
    assert!(error.contains("keep the body inside let"), "{error}");
    assert!(error.contains("(let x 1 y 2 (+ x y))"), "{error}");
    assert!(err("1 2").contains("wrap several in (do ...)"));
}

#[test]
fn instruction_examples_match_the_language() {
    for source in [
        r#"(let a 2 b (+ a 3) {"sum": (+ a b)})"#,
        r#"(concat "line " (str 42))"#,
    ] {
        assert!(DESCRIPTION.contains(source));
        assert!(eval(source).is_ok());
    }
    let source = r#"(let reply (call "read_file" {"path":"rows.json"}) rows (json (get reply "data" "content")) (sum row rows (get row "amount")))"#;
    assert!(Program::compile(source, &Limits::default()).is_ok());
}

#[test]
fn bindings_are_lexical_and_scoped() {
    assert_eq!(ok("(let x 1 (let y (+ x 1) (let x 10 (+ x y))))"), "12");
    assert_eq!(ok("(let x 1 (do (let x 2 x) x))"), "1");
    assert!(err("(let x 1 y)").contains("unknown variable y"));
    assert!(err("(let x x 1)").contains("unknown variable x"));
    assert_eq!(
        ok(r#"(let keys (list 2 1) (list (len keys) (keys {"a": keys})))"#),
        r#"[2,["a"]]"#
    );
    assert!(err("(let f 1 (f 2))").contains("no user-defined functions"));
    // comments and whitespace
    assert_eq!(ok("; leading\n(+ 1 ; inline\n 2)\n"), "3");
}

#[test]
fn control_flow_is_strictly_boolean_and_short_circuits() {
    assert_eq!(ok("(if (< 1 2) \"yes\" \"no\")"), "\"yes\"");
    assert!(err("(if 1 2 3)").contains("booleans"));
    assert_eq!(ok("(and false (= (/ 1 0) 1))"), "false");
    assert_eq!(ok("(or true (= (/ 1 0) 1))"), "true");
    assert!(err("(and true 1)").contains("booleans"));
    assert!(err("(or false null)").contains("booleans"));
    assert_eq!(ok("(not (= 1 2))"), "true");
}

#[test]
fn iteration_forms_preserve_order() {
    assert_eq!(ok("(map x (list 1 2 3) (* x 2))"), "[2,4,6]");
    assert_eq!(ok("(filter x (list 1 2 3 4) (> x 2))"), "[3,4]");
    assert_eq!(ok("(reduce acc 0 x (list 1 2 3) (+ acc x))"), "6");
    assert_eq!(ok("(reduce acc 5 x (list) (+ acc x))"), "5");
    assert_eq!(
        ok(
            r#"(sort-by r (list (object "k" 2 "n" "b") (object "k" 1 "n" "a") (object "k" 2 "n" "c")) (get r "k"))"#
        ),
        r#"[{"k":1,"n":"a"},{"k":2,"n":"b"},{"k":2,"n":"c"}]"#
    );
    assert_eq!(ok(r#"(sort-by s (list "b" "a") s)"#), r#"["a","b"]"#);
    assert!(err(r#"(sort-by s (list "b" 1) s)"#).contains("all numbers or all strings"));
    assert!(err("(filter x (list 1) 1)").contains("booleans"));
    assert!(err("(map x 1 x)").contains("iteration needs an array, not number"));
    assert!(err(r#"(map x (object "a" 1) x)"#).contains("(keys object)"));
    // nested iteration and accumulator visibility
    assert_eq!(
        ok("(map x (list 1 2) (reduce a 0 y (list 10 20) (+ a (* x y))))"),
        "[30,60]"
    );
    assert!(err("(reduce acc 0 x acc acc)").contains("unknown variable acc"));
}

#[test]
fn data_builtins() {
    let row = r#"(object "a" (list 1 (object "b" "deep")))"#;
    assert_eq!(ok(&format!("(get {row} \"a\" 1 \"b\")")), "\"deep\"");
    assert!(err(&format!("(get {row} \"z\")")).contains("missing key \"z\"; keys are a"));
    assert!(err("(get (list 1) 1)").contains("outside an array of 1"));
    assert!(err("(get (list 1) 0.5)").contains("outside"));
    assert_eq!(
        ok(&format!(
            "(list (has {row} \"a\") (has {row} \"z\") (has (list 1) 0))"
        )),
        "[true,false,true]"
    );
    assert_eq!(
        ok(r#"(list (len "é") (len (list 1 2)) (len (object "a" 1)))"#),
        "[2,2,1]"
    );
    assert_eq!(ok(r#"(keys (object "b" 1 "a" 2))"#), r#"["a","b"]"#);
    assert_eq!(ok(r#"(concat "a" "b" "c")"#), r#""abc""#);
    assert_eq!(ok("(concat (list 1) (list 2 3))"), "[1,2,3]");
    assert!(err(r#"(concat "a" (list))"#).contains("all strings or all arrays"));
    assert_eq!(ok(r#"(split "a,b,,c" ",")"#), r#"["a","b","","c"]"#);
    assert!(err(r#"(split "a" "")"#).contains("non-empty"));
    assert_eq!(
        ok(r#"(list (contains "hello" "ell") (contains (list 1 "x") "x") (contains (list) 1))"#),
        "[true,true,false]"
    );
    assert_eq!(ok("(slice (list 1 2 3 4) 1 3)"), "[2,3]");
    assert_eq!(ok("(slice (list 1 2) 1 99)"), "[2]");
    assert_eq!(ok(r#"(slice "hello" 1 3)"#), r#""el""#);
    assert!(err(r#"(slice "é" 0 1)"#).contains("character boundaries"));
    assert_eq!(ok(r#"(str (list 1 "a"))"#), r#""[1,\"a\"]""#);
    assert_eq!(ok("(str 2.5)"), r#""2.5""#);
    assert_eq!(
        ok(r#"(list (< "a" "b") (>= 2 2) (<= 3 2))"#),
        "[true,true,false]"
    );
}

#[test]
fn arithmetic_is_finite_float() {
    assert_eq!(ok("(+ 1 2 3)"), "6");
    assert_eq!(ok("(* 2 3 4)"), "24");
    assert_eq!(ok("(- 1 3)"), "-2");
    assert_eq!(ok("(/ 1 4)"), "0.25");
    assert!(err("(/ 1 0)").contains("division by zero"));
    assert!(err("(* 1e308 10)").contains("not finite"));
    assert!(err("(+ 1 \"2\")").contains("needs numbers"));
    assert!(err("1e400").contains("finite"));
    assert!(err("(= (list) (list))").contains("not comparable"));
}

#[test]
fn large_integers_keep_exact_tokens() {
    let big = "123456789012345678901234567890";
    assert_eq!(ok(big), big);
    assert_eq!(ok(&format!("(json \"[{big}]\")")), format!("[{big}]"));
    assert_eq!(ok(&format!("(= {big} {big})")), "true");
    assert_eq!(ok("(= 9007199254740993 9007199254740992)"), "false");
    assert_eq!(ok("(= 9007199254740992 (* 4503599627370496 2))"), "true");
    assert!(err(&format!("(+ {big} 1)")).contains("exact tokens"));
    assert!(err(&format!("(< {big} 1)")).contains("cannot be ordered"));
    assert_eq!(ok("9007199254740991"), "9007199254740991");
    let mut host = Fake::default();
    eval_with(
        &format!("(call \"t\" (object \"id\" {big}))"),
        &Limits::default(),
        &mut host,
    )
    .unwrap();
    assert_eq!(host.calls[0].1, format!("{{\"id\":{big}}}"));
}

#[test]
fn json_parsing_is_strict() {
    assert_eq!(
        ok(r#"(json "{\"b\":[1,2.5,{\"c\":null}],\"a\":\"\\ud83d\\ude00\"}")"#),
        r#"{"a":"😀","b":[1,2.5,{"c":null}]}"#
    );
    for bad in [
        r#""{""#,
        r#""[1,]""#,
        r#""01""#,
        r#""1.""#,
        r#""{\"a\":1,\"a\":2}""#,
        r#""\"\\ud800\"""#,
        r#""[1] 2""#,
        r#""nul""#,
        r#""\"\\x\"""#,
    ] {
        let message = err(&format!("(json {bad})"));
        assert!(
            message.contains("invalid JSON") || message.contains("duplicate"),
            "{bad}: {message}"
        );
    }
    let deep = format!("(json \"{}{}\")", "[".repeat(200), "]".repeat(200));
    assert!(err(&deep).contains("too deep"));
}

#[test]
fn calls_return_text_and_data_and_errors_stop() {
    let mut host = Fake {
        replies: vec![
            Ok(Reply {
                text: r#"{"output":"x","running":false}"#.into(),
                data: Data::FromText,
            }),
            Ok(Reply {
                text: "1: numbered".into(),
                data: Data::Value(
                    serde_json::json!({"content":"numbered\n","n":12_345_678_901_234_567_890_u64}),
                ),
            }),
            Ok(Reply {
                text: "{not json".into(),
                data: Data::FromText,
            }),
            Err("the user declined this action".into()),
        ],
        ..Fake::default()
    };
    let out = eval_with(
        r#"(list (get (call "shell" (object "action" "run")) "data" "output")
                 (get (call "read_file" (object)) "data")
                 (get (call "x" (object)) "data"))"#,
        &Limits::default(),
        &mut host,
    )
    .unwrap();
    assert_eq!(
        out,
        r#"["x",{"content":"numbered\n","n":12345678901234567890},null]"#
    );
    assert_eq!(
        host.calls[0],
        ("shell".into(), r#"{"action":"run"}"#.into())
    );
    let failure = eval_with(
        r#"(do (call "a" (object)) (call "b" (object)))"#,
        &Limits::default(),
        &mut host,
    )
    .unwrap_err();
    assert_eq!(failure.message, "the user declined this action");
    assert_eq!(failure.at, Some((1, 5)));
    assert_eq!(host.calls.len(), 4, "the second call never ran");
    assert!(err("(call \"x\" 1)").contains("argument object"));
    assert!(err("(call 1 (object))").contains("name string"));
}

#[test]
fn limits_bound_work() {
    let tight = |f: fn(&mut Limits)| {
        let mut limits = Limits::default();
        f(&mut limits);
        limits
    };
    let run = |source: &str, limits: Limits| {
        eval_with(source, &limits, &mut Fake::default())
            .unwrap_err()
            .to_string()
    };
    assert!(run("(list 1 2)", tight(|l| l.source = 4)).contains("source exceeds"));
    assert!(run("(not (not true))", tight(|l| l.depth = 1)).contains("depth 1"));
    assert!(run("(list 1 2 3)", tight(|l| l.instructions = 2)).contains("instructions"));
    let spin = "(map a (list 1 2 3 4 5 6 7 8 9 10) (map b (list 1 2 3 4 5 6 7 8 9 10) (map c (list 1 2 3 4 5 6 7 8 9 10) (+ a (+ b c)))))";
    assert!(run(spin, tight(|l| l.steps = 5000)).contains("steps"));
    assert!(run(spin, tight(|l| l.values = 500)).contains("values"));
    let blowup = r#"(reduce s "xxxxxxxxxxxxxxxx" i (list 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20) (concat s s))"#;
    assert!(run(blowup, Limits::default()).contains("data bytes"));
    let calls = r#"(map i (list 1 2 3) (call "t" (object)))"#;
    assert!(run(calls, tight(|l| l.calls = 2)).contains("2 tool calls"));
    let deep = format!(
        "(reduce v (list) i (json \"[{}]\") (list v))",
        vec!["0"; 200].join(",")
    );
    assert!(run(&deep, Limits::default()).contains("nest deeper"));
    assert!(run(r#"(concat "a" "b")"#, tight(|l| l.output = 3)).contains("smaller summary"));
}

#[test]
fn syntax_errors_report_positions() {
    let at = |source: &str| eval(source).unwrap_err().at;
    assert_eq!(at("(if true 1"), Some((1, 1)));
    assert_eq!(at("(+ 1 2) 3"), Some((1, 9)));
    assert_eq!(at("\n  (nope 1)"), Some((2, 3)));
    assert_eq!(at("(+ 1 \"x)"), Some((1, 6)));
    assert!(err("1 2").contains("one expression"));
    assert!(err("").contains("empty"));
    assert!(err("(1 2)").contains("form name"));
    assert!(err("12abc").contains("must end at a space"));
    assert!(err(r#"(list "a"b)"#).contains("must end at a space"));
    assert!(err("(if true 1)").contains("(if condition then else)"));
}

#[test]
fn cancellation_stops_long_runs_and_calls() {
    let program = Program::compile(
        "(map a (list 1 2 3 4 5 6 7 8 9 10) (map b (list 1 2 3 4 5 6 7 8 9 10) (map c (list 1 2 3 4 5 6 7 8 9 10) (+ a b))))",
        &Limits::default(),
    )
    .unwrap();
    let cancelled = AtomicBool::new(true);
    let failure = program.run(&mut Fake::default(), &cancelled).unwrap_err();
    assert_eq!(failure.message, "cancelled");
    let mut host = Fake::default();
    let program = Program::compile(r#"(call "t" (object))"#, &Limits::default()).unwrap();
    assert!(program.run(&mut host, &cancelled).is_err());
    assert_eq!(host.calls.len(), 0);
}

#[test]
fn outer_arguments_are_strict() {
    assert_eq!(source(&serde_json::json!({"source":"1"})), Ok("1"));
    assert!(source(&serde_json::json!({"source":1})).is_err());
    assert!(source(&serde_json::json!({"source":"1","x":1})).is_err());
    assert!(source(&serde_json::json!([])).is_err());
}

#[test]
fn programs_are_reusable_and_runs_share_nothing() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Program>();
    let program = Program::compile("(let x (list 1 2) (concat x x))", &Limits::default()).unwrap();
    for _ in 0..3 {
        assert_eq!(
            program
                .run(&mut Fake::default(), &AtomicBool::new(false))
                .unwrap(),
            "[1,2,1,2]"
        );
    }
}

/// A small deterministic generator, so failures reproduce without a seed file.
struct Lcg(u64);
#[allow(clippy::cast_possible_truncation, reason = "small test indexes")]
impl Lcg {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
    fn string(&mut self) -> String {
        const PIECES: &[&str] = &[
            "a",
            "key",
            "\"",
            "\\",
            "\n",
            "\t",
            "\u{1}",
            "é",
            "界",
            "😀",
            "/",
            "status",
            "\u{7f}",
            "0123456789abcdef",
        ];
        (0..self.next(6))
            .map(|_| PIECES[self.next(PIECES.len() as u64) as usize])
            .collect()
    }
    fn value(&mut self, depth: u32) -> serde_json::Value {
        match self.next(if depth > 4 { 4 } else { 7 }) {
            0 => serde_json::Value::Null,
            1 => serde_json::Value::Bool(self.next(2) == 0),
            2 if self.next(2) == 0 => {
                serde_json::json!(i64::try_from(self.next(1 << 40)).unwrap() - (1 << 39))
            }
            2 => {
                // decimals across the fast path's digit and scale bounds.
                let scale = [1.0, 10.0, 100.0, 1e6, 1e15, 3.0][self.next(6) as usize];
                #[expect(clippy::cast_precision_loss, reason = "test data")]
                let n = (self.next(1 << 50) as f64) / scale;
                let n = if self.next(2) == 0 { n } else { -n };
                // our encoder spells integral numbers without serde's ".0".
                #[expect(clippy::cast_possible_truncation, reason = "integral test data")]
                if n.fract() == 0.0 {
                    serde_json::json!(n as i64)
                } else {
                    serde_json::json!(n)
                }
            }
            3 => serde_json::Value::String(self.string()),
            4 | 5 => {
                // rows share key orders, exercising the shape cache.
                let keys = ["id", "status", self.string().leak(), "amount"];
                let n = self.next(5) as usize;
                serde_json::Value::Object(
                    keys.iter()
                        .take(n)
                        .map(|k| ((*k).to_string(), self.value(depth + 1)))
                        .collect(),
                )
            }
            _ => {
                serde_json::Value::Array((0..self.next(6)).map(|_| self.value(depth + 1)).collect())
            }
        }
    }
}

fn sort_keys(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            map.sort_keys();
            map.values_mut().for_each(sort_keys);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(sort_keys),
        _ => {}
    }
}

#[test]
fn parser_matches_serde_json_on_generated_documents() {
    let mut rng = Lcg(7);
    for _ in 0..2000 {
        let document = serde_json::Value::Array((0..rng.next(8)).map(|_| rng.value(0)).collect());
        let text = if rng.next(2) == 0 {
            serde_json::to_string(&document).unwrap()
        } else {
            serde_json::to_string_pretty(&document).unwrap()
        };
        let mut budget = Budget::unlimited();
        let parsed = json::parse(&text, &mut budget).unwrap_or_else(|e| panic!("{text}: {e}"));
        let mut ours = String::new();
        value::encode(&parsed, &mut ours);
        // other crates can enable preserve_order; compare with sorted keys.
        let mut document = document;
        sort_keys(&mut document);
        let expected = serde_json::to_string(&document).unwrap();
        assert_eq!(ours, expected);
    }
}

#[test]
fn let_binds_several_names_in_order() {
    assert_eq!(
        ok("(let a 1 b (+ a 1) c (* b 10) (list a b c))"),
        "[1,2,20]"
    );
    assert_eq!(ok("(let a 1 a (+ a 1) a)"), "2");
    assert!(err("(let a 1 b 2)").contains("no body after its last binding b"));
    assert!(err("(let a)").contains("(let name value [name value]... body); got 1 argument"));
    assert!(err("(let a 1 (list a) 2 a)").contains("expected a variable name"));
}

#[test]
fn shorthands_models_reach_for() {
    assert_eq!(ok("(slice [1 2 3 4] 2)"), "[3,4]");
    assert_eq!(ok(r#"(slice "service=billing" 8)"#), r#""billing""#);
    assert_eq!(ok("(list (+ 3) (* 4))"), "[3,4]");
    assert!(err(r#"(+ "a")"#).contains("needs numbers"));
    // a closing bracket closes the forms left open inside it.
    assert_eq!(ok(r#"{"r" (reverse (list 1 2)}"#), r#"{"r":[2,1]}"#);
    assert_eq!(ok("[(+ 1 2 (* 2 3]"), "[9]");
}

#[test]
fn sum_totals_without_reduce() {
    assert_eq!(ok("(sum x [1 2 3.5] (* x 2))"), "13");
    assert_eq!(ok("(sum x [] x)"), "0");
    assert!(err(r#"(sum x ["a"] x)"#).contains("sum needs numbers, not string"));
    assert_eq!(
        ok(
            r#"(let g (group-by r [{"k":"a","n":1} {"k":"b","n":2} {"k":"a","n":3}] (get r "k"))
               (map k (keys g) [k (sum r (get g k) (get r "n")) (len (get g k))]))"#
        ),
        r#"[["a",4,2],["b",2,1]]"#
    );
}

#[test]
fn grouping_and_object_updates() {
    let rows = r#"(list (object "c" "x" "n" 1) (object "c" "y" "n" 2) (object "c" "x" "n" 3))"#;
    assert_eq!(
        ok(&format!(
            r#"(let g (group-by r {rows} (get r "c")) (map k (keys g) (list k (reduce t 0 r (get g k) (+ t (get r "n"))))))"#
        )),
        r#"[["x",4],["y",2]]"#
    );
    assert!(err(&format!(r#"(group-by r {rows} (get r "n"))"#)).contains("wrap them in (str ...)"));
    assert_eq!(
        ok(&format!(
            r#"(reduce acc (object) r {rows} (assoc acc (get r "c") (+ (get-or acc (get r "c") 0) (get r "n"))))"#
        )),
        r#"{"x":4,"y":2}"#
    );
    assert_eq!(ok(r#"(assoc (object "b" 1) "a" 2)"#), r#"{"a":2,"b":1}"#);
    assert_eq!(ok(r#"(assoc (object "a" 1) "a" 2)"#), r#"{"a":2}"#);
    assert_eq!(
        ok("(list (get-or (list 1) 5 0) (get-or (list 1) 0 0))"),
        "[0,1]"
    );
    assert!(err(r#"(get-or "s" "k" 0)"#).contains("get-or needs"));
    assert_eq!(
        ok("(list (round 2.5) (round -2.5) (round 1.005 2) (round 202855.41499 2))"),
        "[3,-3,1,202855.41]"
    );
    assert!(err("(round 1 1.5)").contains("integer from 0 to 15"));
    assert_eq!(ok("(round 1e300 15)"), ok("1e300"));
}

#[test]
fn the_end_of_the_source_closes_open_forms() {
    assert_eq!(ok("(let a (list 1 2)\n  (map x a (+ x 1))"), "[2,3]");
    assert_eq!(ok("(do (list 1 (list 2"), "[1,[2]]");
    // extra or misplaced parentheses still fail.
    assert_eq!(ok("(list 1))"), "[1]");
    assert!(err("(list 1)) 2").contains("one expression"));
    assert!(
        err("(call \"x\" (object) (list 1)")
            .contains("(call ...) has 3 arguments but takes at most 2")
    );
    assert!(err("(list \"open").contains("unterminated string"));
}

#[test]
fn negation_and_reverse() {
    assert_eq!(ok("(list (- 3) (- 1 3))"), "[-3,-2]");
    assert_eq!(ok("(reverse (sort-by x (list 2 3 1) x))"), "[3,2,1]");
    assert!(err("(- 1 2 3)").contains("(- a b, or (- a) to negate)"));
}

#[test]
fn the_advertised_example_runs() {
    let source = DESCRIPTION
        .lines()
        .find_map(|line| line.strip_prefix("Example: "))
        .unwrap();
    let rows = r#"[{"status":"paid","customer":"a","amount":1.005},{"status":"open","customer":"a","amount":5},{"status":"paid","customer":"b","amount":2}]"#;
    let mut host = Fake {
        replies: vec![Ok(Reply {
            text: String::new(),
            data: Data::Value(serde_json::json!({"content": rows})),
        })],
        ..Fake::default()
    };
    let out = eval_with(source, &Limits::default(), &mut host).unwrap();
    assert_eq!(out, r#"[["a",1],["b",2]]"#);
}

#[test]
fn shared_values_cannot_encode_past_the_limits() {
    // each level doubles the encoding while memory stays linear.
    let mut source = String::from("(let x0 (list \"0123456789\" \"0123456789\")");
    for i in 1..40 {
        let _ = write!(source, " x{i} (list x{} x{})", i - 1, i - 1);
    }
    let last = |body: &str| format!("{source} {body})");
    assert!(err(&last("x39")).contains("final result exceeds"));
    assert!(err(&last("(str x39)")).contains("data bytes"));
    let mut host = Fake::default();
    let failure = eval_with(
        &last(r#"(call "t" (object "a" x39))"#),
        &Limits::default(),
        &mut host,
    )
    .unwrap_err();
    assert!(failure.message.contains("data bytes"), "{failure}");
    assert_eq!(host.calls.len(), 0);
    // concat charges its result before building it.
    let big = r#"(let s (reduce s "x" i (list 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24) (concat s s)) (len s))"#;
    assert!(err(big).contains("data bytes"));
}

#[test]
fn scans_count_as_steps() {
    // a 1 MiB string scanned in a short loop must hit the step limit.
    let source = r#"(let s (reduce s "xxxxxxxxxxxxxxxx" i (list 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16) (concat s s))
        (reduce n 0 a (map i (list 1 2 3 4 5 6 7 8 9 10) i)
          (reduce m n b (map i (list 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20) i)
            (if (contains s "y") (+ m 1) m))))"#;
    assert!(err(source).contains("steps"), "{}", err(source));
}

#[test]
fn string_literals_may_span_lines() {
    assert_eq!(ok("\"a\n\tb\""), r#""a\n\tb""#);
    assert_eq!(ok("(len \"line one\nline two\")"), "17");
    assert!(err("\"\u{1}\"").contains("control character"));
}

#[test]
fn a_missing_parenthesis_points_at_the_form_that_swallowed_the_rest() {
    // the ) that should close reduce is missing; sorted moved inside it.
    let source =
        "(let rows [1 2]\n  total (reduce t 0 r rows (+ t r)\n  doubled (* total 2)\n  doubled)";
    let e = eval(source).unwrap_err();
    assert_eq!(e.at, Some((2, 9)), "{e}");
    assert!(
        e.message
            .contains("(reduce ...) has 8 arguments but takes at most 5"),
        "{e}"
    );
    assert!(
        e.message
            .contains("moved in from after it: doubled, (* ...), doubled. Close the reduce"),
        "{e}"
    );
}

#[test]
fn json_literals_read_as_data() {
    assert_eq!(
        ok(r#"{"b":[1,{"c":null}],"a":"x"}"#),
        r#"{"a":"x","b":[1,{"c":null}]}"#
    );
    assert_eq!(
        ok("(reduce acc {} x [1,2] (assoc acc (str x) x))"),
        r#"{"1":1,"2":2}"#
    );
    assert_eq!(ok("(len [])"), "0");
    assert_eq!(
        ok(r#"(let f "x.json" n 3 {"path": f, "lines": [n (+ n 1)]})"#),
        r#"{"lines":[3,4],"path":"x.json"}"#
    );
    assert_eq!(ok(r#"{"a" : 1 "b": [1 2 3]}"#), r#"{"a":1,"b":[1,2,3]}"#);
    assert!(err(r#"{"a":}"#).contains("needs a value"));
    assert!(err("{a: 1}").contains("keys must be strings"));
    assert_eq!(ok(r#"{"a" 1 "b" [2]}"#), r#"{"a":1,"b":[2]}"#);
    assert!(err(r#"{"a"}"#).contains("needs a value"));
    assert!(err("[1 2)").contains("mismatched"));
    assert_eq!(ok(r#"{"a": [1, 2"#), r#"{"a":[1,2]}"#);
}

#[test]
fn spec_advertises_every_direct_only_tool() {
    let description = spec().description;
    for name in FORBIDDEN {
        assert!(
            description.contains(&format!("`{name}`")),
            "{name}: {description}"
        );
    }
    assert!(description.contains("call them directly"));
}

#[test]
fn programs_cannot_reach_session_coordination_tools() {
    // they run in the session, not the tool set, and reach other sessions.
    for tool in crate::sessions::definitions() {
        assert!(FORBIDDEN.contains(&tool.name.as_str()), "{}", tool.name);
    }
}
