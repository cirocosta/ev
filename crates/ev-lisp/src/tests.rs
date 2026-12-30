use super::*;
use serde_json::json;
use std::fmt::Write as _;
use std::sync::atomic::AtomicBool;

mod corpus;

#[derive(Default)]
struct Fake {
    calls: Vec<(String, String)>,
    replies: Vec<std::result::Result<Reply, String>>,
}
impl Host for Fake {
    fn can_defer(&mut self, name: &str, _from_call: bool) -> Result<bool, String> {
        Ok(reads(name))
    }
    fn call(&mut self, name: &str, arguments: &str) -> std::result::Result<Reply, String> {
        self.calls.push((name.into(), arguments.into()));
        if self.replies.is_empty() {
            return Ok(Reply::default());
        }
        self.replies.remove(0)
    }
    fn try_call(
        &mut self,
        name: &str,
        arguments: &str,
    ) -> std::result::Result<std::result::Result<Reply, String>, String> {
        Ok(self.call(name, arguments))
    }
}

fn defaults() -> Limits {
    Limits::default()
}

/// What these tests' hosts let a program defer.
fn reads(name: &str) -> bool {
    ["read_file", "glob_files", "grep_files"].contains(&name)
}

fn limited(set: impl FnOnce(&mut Limits)) -> Limits {
    let mut limits = defaults();
    set(&mut limits);
    limits
}

fn eval_with(
    source: &str,
    limits: &Limits,
    host: &mut dyn Host,
) -> std::result::Result<String, Error> {
    Program::compile(source, limits)?.run(host, &AtomicBool::new(false))
}
fn eval(source: &str) -> std::result::Result<String, Error> {
    eval_with(source, &defaults(), &mut Fake::default())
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
fn computed_literal_keys_point_to_object_constructor() {
    let error = eval(r#"(let key "北" {key:3})"#).unwrap_err();
    assert_eq!(error.at, Some((1, 17)));
    assert!(
        error
            .message
            .contains("use (object key value ...) for computed keys"),
        "{error}"
    );
    assert_eq!(ok(r#"(let key "北" (object key 3))"#), r#"{"北":3}"#);
}

#[test]
fn premature_let_close_explains_body_placement() {
    let error = err("(let x 1 y 2) (+ x y)");
    assert!(error.contains("keep the body inside let"), "{error}");
    assert!(error.contains("(let x 1 y 2 (+ x y))"), "{error}");
    assert!(err("1 2").contains("wrap several in (do ...)"));
}

#[test]
fn map_reads_a_nested_array() {
    let source = r#"(let doc {"rows":[{"n":2},{"n":5}]} rows (get doc "rows") (map row rows (get row "n")))"#;
    assert_eq!(ok(source), "[2,5]");
}

#[test]
fn get_or_guards_a_nullable_sum() {
    let source =
        r#"(sum row rows (let value (get-or row "amount" 0) (if (= value null) 0 value)))"#;
    let rows = r#"[{} {"amount":null} {"amount":-2} {"amount":5}]"#;
    assert_eq!(ok(&format!("(let rows {rows} {source})")), "3");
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
    assert!(err("(let f 1 (f 2))").contains("f is a variable, not a function"));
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
    // the description promises stability; sorting twice breaks ties.
    assert_eq!(
        ok(
            r#"(map r (sort-by r (sort-by r [["b" 1] ["c" 2] ["a" 1] ["d" 2]] (get r 0)) (- (get r 1))) (get r 0))"#
        ),
        r#"["c","d","a","b"]"#
    );
    assert!(err(r#"(sort-by s (list "b" 1) s)"#).contains("all numbers or all strings"));
    assert!(err("(sort-by x [3 null 1] x)").contains("all numbers or all strings, not null"));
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
fn object_iteration_distinguishes_nested_arrays_from_keys() {
    let source = r#"(let document {"items":[2 4 8]} (sum item document item))"#;
    let error = err(source);
    assert!(error.contains("select its array field with get"), "{error}");
    assert!(error.contains("(keys object)"), "{error}");
    assert_eq!(
        ok(r#"(let document {"items":[2 4 8]} (sum item (get document "items") item))"#),
        "14"
    );
    assert_eq!(ok(r#"(map key (keys {"a":1}) key)"#), r#"["a"]"#);
}

#[test]
fn data_builtins() {
    let row = r#"(object "a" (list 1 (object "b" "deep")))"#;
    assert_eq!(ok(&format!("(get {row} \"a\" 1 \"b\")")), "\"deep\"");
    assert!(err(&format!("(get {row} \"z\")")).contains("missing key \"z\"; keys are \"a\""));
    assert!(err("(get (list 1) 1)").contains("outside an array of 1"));
    assert!(err("(get (list 1) 0.5)").contains("not a whole number, in an array of 1"));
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
fn type_inspects_json_without_comparing_collections() {
    assert_eq!(
        ok(r#"(map value [null true 42 9007199254740993 "x" [] {}] (type value))"#),
        r#"["null","boolean","number","number","string","array","object"]"#
    );
    let source =
        r#"(map value [null {"n":2} []] (if (= (type value) "object") (get value "n") 0))"#;
    assert_eq!(ok(source), "[0,2,0]");
    assert!(err("(type)").contains("type"));
    assert!(err("(type 1 2)").contains("type"));
    for value in ["recipe", "[recipe]", r#"{"nested":[recipe]}"#] {
        let source = format!(r#"(let recipe (defer "read_file" {{"path":"x"}}) (type {value}))"#);
        let mut host = Fake::default();
        let error = eval_with(&source, &defaults(), &mut host).unwrap_err();
        assert!(error.message.contains("unresolved recipe"), "{error}");
        assert_eq!(host.calls, []);
    }
}

#[test]
fn contains_preserves_scalar_comparison_failures_and_short_circuits() {
    for source in [
        "(contains [{} 1] 1)",
        "(contains [1] {})",
        "(contains [[1]] [1])",
        "(contains [{}] {})",
    ] {
        assert!(err(source).contains("not comparable"), "{source}");
    }
    assert_eq!(ok("(contains [1 {}] 1)"), "true");
    assert_eq!(ok("(contains [] {})"), "false");
    assert_eq!(ok(r#"(contains [null false "1" 1] 1)"#), "true");
    assert_eq!(ok(r#"(contains [null false "1"] 1)"#), "false");
    assert_eq!(ok("(contains [9007199254740993] 9007199254740993)"), "true");
    assert_eq!(
        ok("(contains [9007199254740993] 9007199254740992)"),
        "false"
    );
    assert!(
        err(r#"(contains [1 (defer "read_file" {"path":"x"})] 1)"#).contains("unresolved recipe")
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
fn integer_arithmetic_refuses_to_round_past_2_53() {
    for source in [
        "(* 94906267 94906267)",
        "(+ 9007199254740991 2)",
        "(- -9007199254740991 2)",
        "(sum x [4503599627370497 4503599627370497 1] x)",
        "(reduce a 9007199254740991 x [1] (+ a x))",
    ] {
        let error = err(source);
        assert!(
            error.contains("do not support arithmetic"),
            "{source}: {error}"
        );
    }
    assert_eq!(ok("(+ 9007199254740990 1)"), "9007199254740991");
    assert_eq!(ok("(* 1e300 2)"), "2e+300");
    assert_eq!(ok("(sum x [1e300 1] x)"), "1e+300");
    assert_eq!(ok("(+ 0.5 9007199254740991)"), "9007199254740992.0");
    assert_eq!(ok("(sum x [0.5 9007199254740991] x)"), "9007199254740992.0");
    assert!(err("(sum x [1e308 1e308] x)").contains("not finite"));
}

#[test]
fn large_integers_keep_exact_tokens() {
    let big = "123456789012345678901234567890";
    assert_eq!(ok(big), big);
    assert_eq!(ok(&format!("(json \"[{big}]\")")), format!("[{big}]"));
    assert_eq!(ok(&format!("(= {big} {big})")), "true");
    assert_eq!(ok("(= 9007199254740993 9007199254740992)"), "false");
    assert_eq!(ok("(= 9007199254740992 9.007199254740992e15)"), "true");
    assert!(err(&format!("(+ {big} 1)")).contains("exact tokens"));
    assert!(err(&format!("(< {big} 1)")).contains("cannot be ordered"));
    assert_eq!(ok("9007199254740991"), "9007199254740991");
    let mut host = Fake::default();
    eval_with(
        &format!("(call \"t\" (object \"id\" {big}))"),
        &defaults(),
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
fn json_errors_quote_a_bounded_excerpt_of_the_input() {
    for (input, quote) in [("1.359s", "at byte 5 in \"1.359s\""), ("05", "\"05\"")] {
        let message = err(&format!("(json \"{input}\")"));
        assert!(message.contains(quote), "{message}");
    }
    let failure = |text: &str| json::parse(text, &mut Budget::unlimited()).unwrap_err();
    assert!(failure("").contains("at byte 0 in \"\""));
    assert!(failure("\u{1}\n").contains(r#"in "\u{1}\n""#));

    // a whole file stays out of the error; multibyte text cannot split the quote.
    let side = format!("\"{}\"", "€".repeat(4000));
    let message = failure(&format!("[{side},oops,{side}]"));
    assert!(message.contains("oops"), "{message}");
    assert!(
        message.contains("...\"") && message.contains("\"..."),
        "{message}"
    );
    assert!(message.len() < 200, "{message}");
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
        &defaults(),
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
        &defaults(),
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
fn try_call_spends_the_same_budgets_as_call() {
    let failing = |n| Fake {
        replies: (0..n).map(|_| Err("error: absent".into())).collect(),
        ..Fake::default()
    };
    let limits = limited(|l| l.calls = 2);
    let mut host = failing(3);
    let error = eval_with(
        r#"(map x [1 2 3] (try-call "edit_file" {}))"#,
        &limits,
        &mut host,
    )
    .unwrap_err();
    assert!(error.message.contains("exceeds 2 tool calls"), "{error}");
    assert_eq!(host.calls.len(), 2, "failed tries used the budget");
    let limits = limited(|l| l.bytes = 8);
    let error = eval_with(r#"(try-call "e" {})"#, &limits, &mut failing(1)).unwrap_err();
    assert!(error.message.contains("data bytes"), "{error}");
    assert!(err(r#"(try-call "x" 1)"#).contains("try-call needs an argument object"));
    assert!(err("(try-call 1 {})").contains("try-call needs a tool name string"));
    let error = err(r#"(try-call "x" {"path":(defer "read_file" {"path":"a"})})"#);
    assert!(error.contains("resolve"), "{error}");
}

#[test]
fn budget_errors_name_their_scope_and_way_forward() {
    for (source, set, budget) in [
        (
            "(map x [1 2 3] x)",
            (|l| l.steps = 1) as fn(&mut Limits),
            "1 steps",
        ),
        ("[1 2 3]", |l| l.values = 1, "1 values"),
        ("(str 12345)", |l| l.bytes = 1, "1 cumulative data bytes"),
        (r#"(call "read_file" {})"#, |l| l.calls = 0, "0 tool calls"),
    ] {
        let failure = eval_with(source, &limited(set), &mut Fake::default()).unwrap_err();
        for part in [
            budget,
            "a budget per program",
            "narrow ",
            "separate programs",
            "shell/Python",
        ] {
            assert!(failure.message.contains(part), "{part}: {failure}");
        }
    }
}

#[test]
fn limits_bound_work() {
    let run = |source: &str, limits: Limits| {
        eval_with(source, &limits, &mut Fake::default())
            .unwrap_err()
            .to_string()
    };
    assert!(run("(list 1 2)", limited(|l| l.source = 4)).contains("source exceeds"));
    assert!(run("(not (not true))", limited(|l| l.depth = 1)).contains("depth 1"));
    assert!(run("(list 1 2 3)", limited(|l| l.instructions = 2)).contains("instructions"));
    let spin = "(map a (list 1 2 3 4 5 6 7 8 9 10) (map b (list 1 2 3 4 5 6 7 8 9 10) (map c (list 1 2 3 4 5 6 7 8 9 10) (+ a (+ b c)))))";
    assert!(run(spin, limited(|l| l.steps = 5000)).contains("steps"));
    assert!(run(spin, limited(|l| l.values = 500)).contains("values"));
    let blowup = r#"(reduce s "xxxxxxxxxxxxxxxx" i (list 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24) (concat s s))"#;
    assert!(run(blowup, defaults()).contains("data bytes"));
    let calls = r#"(map i (list 1 2 3) (call "t" (object)))"#;
    assert!(run(calls, limited(|l| l.calls = 2)).contains("2 tool calls"));
    let deep = format!(
        "(reduce v (list) i (json \"[{}]\") (list v))",
        vec!["0"; 200].join(",")
    );
    assert!(run(&deep, defaults()).contains("nest deeper"));
    assert!(run(r#"(concat "a" "b")"#, limited(|l| l.output = 3)).contains("smaller summary"));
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
        &defaults(),
    )
    .unwrap();
    let cancelled = AtomicBool::new(true);
    let failure = program.run(&mut Fake::default(), &cancelled).unwrap_err();
    assert_eq!(failure.message, "cancelled");
    let mut host = Fake::default();
    let program = Program::compile(r#"(call "t" (object))"#, &defaults()).unwrap();
    assert!(program.run(&mut host, &cancelled).is_err());
    assert_eq!(host.calls.len(), 0);
}

#[test]
fn programs_are_reusable_and_runs_share_nothing() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Program>();
    let program = Program::compile("(let x (list 1 2) (concat x x))", &defaults()).unwrap();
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
        value::encode_within(&parsed, &mut ours, usize::MAX).unwrap();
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
    assert!(err("(let a 1 (list a) 2 a)").contains("(list ...) stands where a name goes"));
    // a step written beside the body, as models do, names itself.
    let step = err("(let x (list 3 1 2) (sort-by v x v) x)");
    assert!(
        step.contains("(sort-by ...) stands where a name goes"),
        "{step}"
    );
    assert!(step.contains("(do"), "{step}");
    let literal = err(r#"(let "x" 1 x)"#);
    assert!(
        literal.contains(r#""x" stands where a name goes"#),
        "{literal}"
    );
    assert!(!literal.contains("(do"), "{literal}");
}

#[test]
fn shorthands_models_reach_for() {
    assert_eq!(ok("(slice [1 2 3 4] 2)"), "[3,4]");
    assert_eq!(ok(r#"(slice "service=billing" 8)"#), r#""billing""#);
    // one argument is a misplaced ): this meant (+ (get [5 6] 0) 1).
    assert!(err("(+ (get [5 6] 0 1))").contains("(+ number number...); got 1 argument"));
    assert!(err("(* 4)").contains("(* number number...); got 1 argument"));
    // a closing bracket closes the forms left open inside it.
    assert_eq!(ok(r#"{"r" (reverse (list 1 2)}"#), r#"{"r":[2,1]}"#);
    assert_eq!(ok("[(+ 1 (* 2 3]"), "[7]");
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
fn null_sum_explains_present_null_and_explicit_default() {
    let source = r#"(sum row [{"cents":null} {} {"cents":5}] (get-or row "cents" 0))"#;
    let error = err(source);
    assert!(error.contains("get-or preserves present null"), "{error}");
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
    assert_eq!(ok("(do (list (list 2"), "[[2]]");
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
fn a_missing_parenthesis_with_two_readings_is_refused() {
    // each one also reads with the last arguments moved out to the enclosing form.
    for (source, moved, inner, outer) in [
        ("(list (+ 1 2 (* 3 4)", "(* ...)", "+", "list"),
        ("(list (+ 1 2 (* 3 4))", "(* ...)", "+", "list"),
        ("[(+ 1 2 (* 3 4)]", "(* ...)", "+", "list"),
        ("(let x 5 (list (+ x 1 (* x 2)", "(* ...)", "+", "list"),
        ("(- (+ 1 2 (* 3 4)", "(* ...)", "+", "-"),
        (r#"{"a" (list 1 2 "b" 3}"#, r#""b" 3"#, "list", "object"),
        ("(round (* 100 (/ 3 12) 2)", "2", "*", "round"),
        (r#"{"share":(round (* 100 (/ 3 12) 2)}"#, "2", "*", "round"),
        (
            "(list (round 1.5 (round 2.5))",
            "(round ...)",
            "round",
            "list",
        ),
        ("(list (+ 1 2 (* 3 4) 5)", "5", "+", "list"),
        ("(list (+ 1 2 3", "3", "+", "list"),
        ("(- (* 2 3 4)", "4", "*", "-"),
        (r#"(num (get {"a":"1"} "a" "0")"#, r#""0""#, "get", "num"),
    ] {
        let error = err(source);
        assert!(
            error.contains(moved)
                && error.contains(&format!("({inner} ...)"))
                && error.contains(&format!("({outer} ...)")),
            "{source}: {error}"
        );
    }
    // the other reading has no room, leaves a form too short, or is not one
    // real programs write, so the end of the source closes these.
    for (source, want) in [
        (r#"(+ 1 (len "ab")"#, "3"),
        ("(sum x [1 2] (+ x 1 (* x 2)", "11"),
        ("(let x 5 (+ x (* x 2)", "15"),
        ("(list (+ 1 (* 2 3)", "[7]"),
        ("(round (+ 1 2 20)", "23"),
        ("(list (round 2.5 1)", "[2.5]"),
        ("(let a 1 (round (+ a 2 3))", "6"),
        (r#"(- (get {"a":{"b":1}} "a" "b")"#, "-1"),
        (r#"{"a" (concat "x" "y"}"#, r#"{"a":"xy"}"#),
        (r#"{"a" (list 1 2}"#, r#"{"a":[1,2]}"#),
    ] {
        assert_eq!(ok(source), want, "{source}");
    }
    // balanced, nothing is in doubt.
    assert_eq!(ok("(list (+ 1 2 (* 3 4)))"), "[15]");
    assert_eq!(ok("[(+ 1 2 (* 3 4))]"), "[15]");
}

#[test]
fn negation_and_reverse() {
    assert_eq!(ok("(list (- 3) (- 1 3))"), "[-3,-2]");
    assert_eq!(ok("(reverse (sort-by x (list 2 3 1) x))"), "[3,2,1]");
    assert!(err("(- 1 2 3)").contains("(- a b, or (- a) to negate)"));
}

#[test]
fn json_a_program_cannot_represent_is_still_whole_text() {
    let whole = format!("[{},1e999]", "1,".repeat(40_000).trim_end_matches(','));
    let mut host = Fake {
        replies: vec![Ok(Reply {
            text: "[1,1 [80000 bytes omitted] 1e999]".into(),
            data: Data::Json(whole.clone()),
        })],
        ..Fake::default()
    };
    let source = r#"(let r (call "t" {}) [(get r "data") (len (get r "text"))])"#;
    assert_eq!(
        eval_with(source, &defaults(), &mut host).unwrap(),
        format!("[null,{}]", whole.len())
    );
}

#[test]
fn a_computed_integer_past_2_53_says_how_to_go_on() {
    let error = err("(/ (* 100000000000000 100) 250000000000000)");
    assert!(error.contains("divide first"), "{error}");
    assert_eq!(ok("(* (/ 100000000000000 250000000000000) 100)"), "40");
}

#[test]
fn a_result_fits_up_to_the_output_limit() {
    let limits = defaults();
    for extra in [0, 1] {
        let mut host = Fake {
            replies: vec![Ok(Reply {
                text: "x".repeat(limits.output - 2 + extra),
                data: Data::Value(serde_json::Value::Null),
            })],
            ..Fake::default()
        };
        let result = eval_with(r#"(get (call "t" {}) "text")"#, &limits, &mut host);
        if extra == 0 {
            assert_eq!(result.unwrap().len(), limits.output);
        } else {
            assert!(result.unwrap_err().message.contains("final result exceeds"));
        }
    }
}

#[test]
fn shared_values_cannot_encode_past_the_defaults() {
    // each level doubles the encoding while memory stays linear.
    let mut source = String::from("(let x0 (list \"0123456789\" \"0123456789\")");
    for i in 1..40 {
        let _ = write!(source, " x{i} (list x{} x{})", i - 1, i - 1);
    }
    let last = |body: &str| format!("{source} {body})");
    assert!(err(&last("x39")).contains("final result exceeds"));
    assert!(err(&last("(str x39)")).contains("steps"));
    let mut host = Fake::default();
    let failure = eval_with(
        &last(r#"(call "t" (object "a" x39))"#),
        &defaults(),
        &mut host,
    )
    .unwrap_err();
    assert!(failure.message.contains("call argument bytes"), "{failure}");
    assert_eq!(host.calls.len(), 0);
    // concat charges its result before building it.
    let big = r#"(let s (reduce s "x" i (list 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28) (concat s s)) (len s))"#;
    assert!(err(big).contains("data bytes"));
}

#[test]
fn call_arguments_stay_bounded_when_data_is_larger() {
    // the journal keeps arguments verbatim for the session's whole life.
    let doubled =
        "(reduce s \"x\" i (slice (split \",,,,,,,,,,,,,,,,,,,,,,\" \",\") 0 22) (concat s s))";
    let source = format!(r#"(let s {doubled} (map i [1 2] (call "t" {{"a":s}})))"#);
    let limits = limited(|l| l.bytes = 64 << 20);
    let mut host = Fake::default();
    let failure = eval_with(&source, &limits, &mut host).unwrap_err();
    assert!(failure.message.contains("call argument bytes"), "{failure}");
    assert_eq!(host.calls.len(), 1, "the second call reached the host");
}

#[test]
fn copied_items_count_as_steps() {
    // 2000 keys copy about 2M entries, each dearer than the bytes a step scans.
    let keys: Vec<String> = (0..2000).map(|i| format!("\"k{i}\"")).collect();
    let source = format!("(len (reduce a {{}} k [{}] (assoc a k 1)))", keys.join(" "));
    let limits = limited(|l| l.steps = 1_000_000);
    let failure = eval_with(&source, &limits, &mut Fake::default()).unwrap_err();
    assert!(failure.message.contains("steps"), "{failure}");
    // an array waiting beneath a per-line op owes nothing until it is an operand.
    let source = format!(
        r#"(len (concat (split "{}" ",") (map i (slice (split "{}" ",") 0 100) (len (split "a b" " ")))))"#,
        ",".repeat(20_000),
        ",".repeat(200)
    );
    let limits = limited(|l| l.steps = 100_000);
    assert_eq!(
        eval_with(&source, &limits, &mut Fake::default()).unwrap(),
        "20101"
    );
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
fn deferred_reads_are_inert_until_demanded() {
    let mut host = Fake::default();
    let output = eval_with(
        r#"(let unused (defer "read_file" {"path":"unused"}) 7)"#,
        &defaults(),
        &mut host,
    )
    .unwrap();
    assert_eq!(output, "7");
    assert_eq!(host.calls.len(), 0);
}

#[test]
fn resolution_without_recipes_preserves_concrete_values() {
    assert_eq!(
        ok(r#"(resolve {"a":[1,true],"b":null})"#),
        r#"{"a":[1,true],"b":null}"#
    );
    assert_eq!(ok("(resolve [])"), "[]");
}

#[test]
fn recipes_require_an_explicit_supported_resolver() {
    assert!(
        err(r#"(resolve (defer "read_file" {"path":"a"}))"#)
            .contains("host does not support deferred reads")
    );
}

#[test]
fn unresolved_recipes_never_become_json_or_eager_arguments() {
    for body in [
        "r",
        "(str [r])",
        "(get r \"data\")",
        "(call \"read_file\" {\"path\":(get r \"data\" \"content\")})",
        "(+ r 1)",
        "(= r r)",
        "(contains [r] 1)",
        "(call \"read_file\" {\"path\":r})",
        "(defer \"read_file\" {\"path\":r})",
    ] {
        let mut host = Fake::default();
        let source = format!(r#"(let r (defer "read_file" {{"path":"a"}}) {body})"#);
        let failure = eval_with(&source, &defaults(), &mut host).unwrap_err();
        assert!(
            failure.to_string().contains("unresolved recipe"),
            "{source}: {failure}"
        );
        assert_eq!(host.calls.len(), 0);
    }
}

#[derive(Default)]
struct DeferredFake {
    calls: Vec<(u32, String, String)>,
    batches: Vec<Vec<u32>>,
    eager: usize,
    response_ids: Option<Vec<u32>>,
    reply_text: String,
}
impl Host for DeferredFake {
    fn can_defer(&mut self, name: &str, from_call: bool) -> Result<bool, String> {
        Ok(if from_call {
            name == MAP_READ
        } else {
            reads(name)
        })
    }
    fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
        self.eager += 1;
        Ok(Reply::default())
    }
    fn resolve(
        &mut self,
        calls: &[DeferredCall],
        max_reply_bytes: usize,
    ) -> Result<Vec<ResolvedReply>, String> {
        if calls.iter().any(|call| !call.from_call) {
            assert!(max_reply_bytes <= MAX_RESOLVED_BYTES);
        }
        self.batches
            .push(calls.iter().map(|call| call.recipe).collect());
        self.calls.extend(
            calls
                .iter()
                .map(|call| (call.recipe, call.name.clone(), call.arguments.clone())),
        );
        let ids = self
            .response_ids
            .take()
            .unwrap_or_else(|| calls.iter().rev().map(|call| call.recipe).collect());
        Ok(ids
            .into_iter()
            .map(|recipe| ResolvedReply {
                recipe,
                reply: Reply {
                    text: self.reply_text.clone(),
                    data: Data::Value(serde_json::json!({"id":recipe,"matches":["a","b"]})),
                },
            })
            .collect())
    }
}

#[test]
fn keyed_read_example_preserves_catalog_identity() {
    struct Keyed(DeferredFake);
    impl Host for Keyed {
        fn can_defer(&mut self, name: &str, _from_call: bool) -> Result<bool, String> {
            Ok(reads(name))
        }
        fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
            Err("the example must use only deferred reads".into())
        }
        fn resolve(
            &mut self,
            calls: &[DeferredCall],
            max_reply_bytes: usize,
        ) -> Result<Vec<ResolvedReply>, String> {
            let mut replies = self.0.resolve(calls, max_reply_bytes)?;
            for reply in &mut replies {
                reply.reply.data = Data::Value(serde_json::json!({
                    "content": if reply.recipe == 0 { "a" } else { "bbbb" }
                }));
            }
            Ok(replies)
        }
    }
    let example = r#"(let reads (reduce acc {} row rows (assoc acc (get row "id") (defer "read_file" {"path":(get row "path")}))) replies (resolve reads) (map row rows [(get row "id") (len (get replies (get row "id") "data" "content"))]))"#;
    let source = format!(
        "(let rows {} {example})",
        r#"[{"id":"z","path":"z.json"} {"id":"a","path":"a.json"}]"#
    );
    let mut host = Keyed(DeferredFake::default());
    assert_eq!(
        Program::compile(&source, &defaults())
            .unwrap()
            .run(&mut host, &AtomicBool::new(false))
            .unwrap(),
        r#"[["z",1],["a",4]]"#
    );
    assert_eq!(host.0.batches, [vec![0, 1]]);
    assert_eq!(host.0.calls.len(), 2);
}

#[test]
fn recipe_identity_survives_reuse_and_reversed_completion() {
    let mut host = DeferredFake::default();
    let source = r#"(let a (defer "read_file" {"path":"a"})
        b (defer "read_file" {"path":"a"})
        replies (resolve {"z":[b a a]})
        again (resolve a)
        [(map r (get replies "z") (get r "data" "id")) (get again "data" "id")])"#;
    assert_eq!(
        eval_with(source, &defaults(), &mut host).unwrap(),
        "[[1,0,0],0]"
    );
    assert_eq!(host.batches, [vec![0, 1]]);
    assert_eq!(host.calls.len(), 2);
    assert_eq!(host.calls[0].2, host.calls[1].2);
}

#[test]
fn staged_fanout_uses_only_resolved_concrete_paths() {
    let mut host = DeferredFake::default();
    let source = r#"(let listing (resolve (defer "glob_files" {"pattern":"*"}))
        reads (map path (get listing "data" "matches") (defer "read_file" {"path":path}))
        replies (resolve reads)
        (map reply replies (get reply "data" "id")))"#;
    assert_eq!(eval_with(source, &defaults(), &mut host).unwrap(), "[1,2]");
    assert_eq!(host.batches, [vec![0], vec![1, 2]]);
    assert_eq!(host.calls[1].2, r#"{"path":"a"}"#);
    assert_eq!(host.calls[2].2, r#"{"path":"b"}"#);
}

#[test]
fn resolver_must_return_the_exact_identity_set() {
    let source = r#"(resolve [(defer "read_file" {}) (defer "read_file" {})])"#;
    for ids in [
        vec![],
        vec![0],
        vec![0, 0],
        vec![0, 2],
        vec![0, u32::MAX],
        vec![0, 1, 2],
    ] {
        let mut host = DeferredFake {
            response_ids: Some(ids.clone()),
            ..DeferredFake::default()
        };
        let failure = eval_with(source, &defaults(), &mut host).unwrap_err();
        assert!(
            failure.to_string().contains("resolver returned"),
            "{ids:?}: {failure}"
        );
    }
}

#[test]
fn recipe_count_arguments_and_combined_calls_are_bounded_before_host() {
    let mut host = DeferredFake::default();
    let constructions = (0..33)
        .map(|_| r#"(defer "read_file" {})"#)
        .collect::<Vec<_>>()
        .join(" ");
    let failure =
        eval_with(&format!("(do {constructions} 1)"), &defaults(), &mut host).unwrap_err();
    assert!(failure.to_string().contains("32 recipes"));
    assert_eq!(host.calls.len(), 0);

    let oversized = r#"(let text (reduce s "x" i [1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16] (concat s s)) (defer "read_file" {"path":text}))"#;
    let failure = eval_with(oversized, &defaults(), &mut host).unwrap_err();
    assert!(
        failure.to_string().contains("recipe arguments exceed"),
        "{failure}"
    );
    assert_eq!(host.calls.len(), 0);

    let limits = limited(|l| l.calls = 2);
    let source =
        r#"(do (call "read_file" {}) (resolve [(defer "read_file" {}) (defer "read_file" {})]))"#;
    let failure = eval_with(source, &limits, &mut host).unwrap_err();
    assert!(failure.to_string().contains("2 tool calls"));
    assert_eq!(host.eager, 1);
    assert_eq!(host.calls.len(), 0);
}

#[test]
fn successful_recipe_reuse_does_not_spend_another_call() {
    let mut host = DeferredFake::default();
    let limits = limited(|l| l.calls = 1);
    let source =
        r#"(let a (defer "read_file" {}) first (resolve a) (get (resolve a) "data" "id"))"#;
    assert_eq!(eval_with(source, &limits, &mut host).unwrap(), "0");
    assert_eq!(host.batches, [vec![0]]);
}

#[test]
fn sort_and_group_diagnose_swapped_item_and_array() {
    for form in ["sort-by", "group-by"] {
        let error = err(&format!(
            r#"(let rows ["a"] key "a" ({form} rows row key))"#
        ));
        assert!(
            error.contains(&format!(
                "unknown variable row; if the item and array are swapped, try ({form} row rows key)"
            )),
            "{error}"
        );
        let typo = err(&format!(r#"(let rows ["a"] ({form} row rowz row))"#));
        assert!(typo.contains("unknown variable rowz"), "{typo}");
        assert!(!typo.contains("swapped"), "{typo}");
    }
}

#[test]
fn deferred_forms_reject_effect_tools_and_have_no_json_reference_syntax() {
    for source in [
        r#"(defer "shell" {})"#,
        r#"(defer "subagent" {})"#,
        r#"(defer "write_file" {})"#,
    ] {
        assert!(err(source).contains("only local builtin reads"));
    }
    assert!(err("(defer 1 {})").contains("name string"));
    assert!(err(r#"(defer "read_file" [])"#).contains("argument object"));
    assert!(err("(ref 1)").contains("unknown form"));
    assert!(err("(resolve 1 2)").contains("got 2 arguments"));
}

#[test]
fn cached_projection_charges_for_long_keys_like_get() {
    struct LongKey(String);
    impl Host for LongKey {
        fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
            unreachable!()
        }
        fn can_defer(&mut self, _: &str, _: bool) -> Result<bool, String> {
            Ok(true)
        }
        fn resolve(
            &mut self,
            calls: &[DeferredCall],
            _: usize,
        ) -> Result<Vec<ResolvedReply>, String> {
            Ok(vec![ResolvedReply {
                recipe: calls[0].recipe,
                reply: Reply {
                    data: Data::Value(serde_json::json!({self.0.clone():7})),
                    ..Reply::default()
                },
            }])
        }
    }
    let key = "x".repeat(60_000);
    let limits = Limits {
        steps: 1_000,
        ..defaults()
    };
    for lookup in [
        format!("(get loaded \"data\" \"{key}\")"),
        format!("(resolve (get r \"data\" \"{key}\"))"),
    ] {
        let source = format!("(let r (defer \"read_file\" {{}}) loaded (resolve r) {lookup})");
        let error = eval_with(&source, &limits, &mut LongKey(key.clone())).unwrap_err();
        assert!(
            error.message.contains("program exceeds 1000 steps"),
            "{error}"
        );
    }
}

#[test]
fn cached_projection_does_not_require_graph_support_for_an_unrelated_read() {
    let mut host = DeferredFake::default();
    let source = r#"(let a (defer "read_file" {}) loaded (resolve a)
                         b (defer "read_file" {})
                      (resolve [(get a "data" "id") b]))"#;
    let result = eval_with(source, &defaults(), &mut host).unwrap();
    assert_eq!(
        result,
        r#"[0,{"data":{"id":1,"matches":["a","b"]},"text":""}]"#
    );
    assert_eq!(host.batches, [vec![0], vec![1]]);
}

#[test]
fn invalid_cached_projection_refuses_new_reads() {
    let mut host = DeferredFake::default();
    let source = r#"(let a (defer "read_file" {}) loaded (resolve a)
                         b (defer "read_file" {})
                      (resolve [b (get a "data" "missing")]))"#;
    let error = eval_with(source, &defaults(), &mut host).unwrap_err();
    assert!(error.message.contains("missing key"), "{error}");
    assert_eq!(host.batches, [vec![0]]);
}

#[test]
fn unused_template_rejects_nested_bare_recipe() {
    let mut host = DeferredFake::default();
    let source = r#"(let a (defer "read_file" {})
                         bad (defer "read_file" {"path":[{"ref":a}]})
                      7)"#;
    let error = eval_with(source, &defaults(), &mut host).unwrap_err();
    assert!(error.message.contains("use a data projection"), "{error}");
    assert_eq!(host.batches, Vec::<Vec<u32>>::new());
}

#[test]
fn graph_templates_are_inert_and_do_not_fall_back_to_flat_resolve() {
    let source = r#"(let a (defer "read_file" {"path":"pointer"})
        b (defer "read_file" {"path":(get a "data" "content")})
        7)"#;
    let mut host = DeferredFake::default();
    assert_eq!(eval_with(source, &defaults(), &mut host).unwrap(), "7");
    assert_eq!(host.calls, []);
    let source = source.replace("7)", "(resolve b))");
    let error = eval_with(&source, &defaults(), &mut host).unwrap_err();
    assert!(
        error
            .message
            .contains("does not support deferred read dependency graphs")
    );
    assert_eq!(host.batches, Vec::<Vec<u32>>::new());

    let source = r#"(resolve (defer "read_file" {"path":{"recipe":0 "path":["data"]}}))"#;
    eval_with(source, &defaults(), &mut host).unwrap();
    assert_eq!(host.calls[0].2, r#"{"path":{"path":["data"],"recipe":0}}"#);
}

#[test]
fn recipe_containers_allow_structural_selection_without_demand() {
    assert_eq!(
        ok(r#"(let a (defer "read_file" {}) xs [a] [(len xs) (has xs 0) (len (reverse xs))])"#),
        "[1,true,1]"
    );
    let mut host = DeferredFake::default();
    let source = r#"(let a (defer "read_file" {}) (get (resolve (get {"a":a} "a")) "data" "id"))"#;
    assert_eq!(eval_with(source, &defaults(), &mut host).unwrap(), "0");
}

#[test]
fn retained_reply_accounting_counts_escaped_text_and_all_tagged_data() {
    for data in [
        Data::FromText,
        Data::Json("{\"key\":\"\\n\"}".into()),
        Data::Value(serde_json::json!({"content":"x", "other":"\"\n\\"})),
    ] {
        let reply = Reply {
            text: "\"\n\\".into(),
            data,
        };
        let bytes = serde_json::to_vec(&reply).unwrap().len();
        assert_eq!(reply.retained_bytes(bytes).unwrap(), bytes);
        assert!(reply.retained_bytes(bytes - 1).is_err());
    }
}

#[test]
fn host_capture_budget_and_cached_expansion_remain_bounded() {
    let limits = limited(|l| l.bytes = 1024);
    let mut host = DeferredFake {
        reply_text: "x".repeat(1024),
        ..DeferredFake::default()
    };
    let failure = eval_with(r#"(resolve (defer "read_file" {}))"#, &limits, &mut host).unwrap_err();
    assert!(failure.to_string().contains("byte limit"), "{failure}");
    assert!(
        failure.to_string().contains("separate programs"),
        "{failure}"
    );

    let mut host = DeferredFake::default();
    let limits = limited(|l| l.values = 32);
    let source = r#"(let a (defer "read_file" {}) b (resolve a) (resolve [a a a a a a a a]))"#;
    let failure = eval_with(source, &limits, &mut host).unwrap_err();
    assert!(failure.to_string().contains("values"), "{failure}");
    assert_eq!(host.batches.len(), 1);
}

#[test]
fn resolve_spends_the_data_budget_like_serial_calls() {
    let limits = limited(|l| l.bytes = 8000);
    let reply = || Reply {
        text: "x".repeat(3000),
        data: Data::Value(serde_json::json!({"id":0,"matches":["a","b"]})),
    };
    let mut serial = Fake {
        replies: vec![Ok(reply()), Ok(reply())],
        ..Fake::default()
    };
    let source = r#"(do (call "read_file" {}) (call "read_file" {}) 1)"#;
    assert_eq!(eval_with(source, &limits, &mut serial).unwrap(), "1");

    // one charge per reply, however often its recipe is demanded again.
    let mut host = DeferredFake {
        reply_text: "x".repeat(3000),
        ..DeferredFake::default()
    };
    let source = r#"(let a (defer "read_file" {}) b (defer "read_file" {})
        (do (resolve [a b]) (resolve [a b]) 1))"#;
    assert_eq!(eval_with(source, &limits, &mut host).unwrap(), "1");

    // earlier stages still leave less room for later ones.
    let limits = limited(|l| l.bytes = 5000);
    let mut host = DeferredFake {
        reply_text: "x".repeat(3000),
        ..DeferredFake::default()
    };
    let source = r#"(let a (defer "read_file" {}) b (defer "read_file" {})
        (do (resolve a) (resolve b) 1))"#;
    let failure = eval_with(source, &limits, &mut host).unwrap_err();
    assert!(failure.to_string().contains("byte limit"), "{failure}");
}

#[test]
fn resolve_traversal_is_bounded_before_requesting_work() {
    let mut host = DeferredFake::default();
    let limits = limited(|l| l.steps = 5);
    let source = r#"(let a (defer "read_file" {}) (resolve [a a a a a a a a]))"#;
    let failure = eval_with(source, &limits, &mut host).unwrap_err();
    assert!(failure.to_string().contains("steps"), "{failure}");
    assert_eq!(host.calls.len(), 0);
}

#[test]
fn cancelled_demand_does_not_request_host_work() {
    let mut host = DeferredFake::default();
    let program = Program::compile(r#"(resolve (defer "read_file" {}))"#, &defaults()).unwrap();
    let failure = program.run(&mut host, &AtomicBool::new(true)).unwrap_err();
    assert!(failure.to_string().contains("cancelled"));
    assert_eq!(host.calls.len(), 0);
}

#[test]
fn exponentially_shared_demands_fail_before_host_work() {
    let mut source = String::from(r#"(let a (defer "read_file" {}) x0 [a a]"#);
    for index in 1..25 {
        let _ = write!(source, " x{index} [x{} x{}]", index - 1, index - 1);
    }
    source.push_str(" (resolve x24))");
    let mut host = DeferredFake::default();
    let failure = eval_with(&source, &defaults(), &mut host).unwrap_err();
    assert!(failure.to_string().contains("values"), "{failure}");
    assert_eq!(host.calls.len(), 0);
}

#[test]
fn failed_demand_stops_before_following_eager_call() {
    struct Failing;
    impl Host for Failing {
        fn can_defer(&mut self, name: &str, _from_call: bool) -> Result<bool, String> {
            Ok(reads(name))
        }
        fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
            panic!("eager call after failed resolve must not execute");
        }
        fn resolve(&mut self, _: &[DeferredCall], _: usize) -> Result<Vec<ResolvedReply>, String> {
            Err("observed read failure after owned drain".into())
        }
    }
    let source = r#"(do (resolve (defer "read_file" {})) (call "read_file" {}))"#;
    let program = Program::compile(source, &defaults()).unwrap();
    let failure = program
        .run(&mut Failing, &AtomicBool::new(false))
        .unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("observed read failure after owned drain")
    );
}

#[test]
fn lookup_diagnostics_identify_bounded_local_segments() {
    for (source, segment, fragment) in [
        (r#"(get null "description")"#, 1, "got null and string"),
        (
            r#"(get {"data":null} "data" "description")"#,
            2,
            "got null and string",
        ),
        (r#"(get {"a":[]} "a" 0)"#, 2, "outside an array"),
        (r#"(get {} "missing")"#, 1, "missing key"),
        ("(get [] -1)", 1, "outside an array"),
        ("(get [] 0.5)", 1, "not a whole number"),
        (r#"(get [] "x")"#, 1, "got array and string"),
        (
            r#"(get {} {"secret":"VALUE-SENTINEL"})"#,
            1,
            "got object and object",
        ),
    ] {
        let failure = eval(source).unwrap_err();
        assert_eq!(failure.at, Some((1, 1)));
        assert!(
            failure.message.contains(&format!("path segment {segment}")),
            "{failure}"
        );
        assert!(failure.message.contains(fragment), "{failure}");
        assert!(!failure.message.contains("VALUE-SENTINEL"));
    }
    let failure = eval("\n (get null 0)").unwrap_err();
    assert_eq!(failure.at, Some((2, 2)));
    let entries = (0..20)
        .map(|i| {
            format!(
                "{}:\"VALUE-SENTINEL\"",
                serde_json::to_string(&format!("{i:02}{}", "😀\n\"".repeat(50))).unwrap()
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let failure = eval(&format!("(get {{{entries}}} \"absent\")")).unwrap_err();
    assert!(failure.to_string().len() <= 1024);
    assert!(failure.message.contains("[truncated]"));
    assert!(!failure.message.contains("VALUE-SENTINEL"));
    assert!(!failure.message.contains("12😀"));
    for key in ["quote\"\n\u{0001}😀".to_owned(), "😀\n\"".repeat(3000)] {
        let encoded = serde_json::to_string(&key).unwrap();
        for source in [
            format!("(get {{}} {encoded})"),
            format!("(get {{{encoded}:\"VALUE-SENTINEL\"}} \"absent\")"),
        ] {
            let failure = eval(&source).unwrap_err();
            assert!(
                failure.to_string().len() <= 1024,
                "{}",
                failure.to_string().len()
            );
            assert!(!failure.message.contains('\n'));
            assert!(!failure.message.contains("VALUE-SENTINEL"));
            assert!(failure.message.contains("\\n"));
            let descriptor = failure
                .message
                .split_once(" (")
                .unwrap()
                .1
                .split_once("): ")
                .unwrap()
                .0;
            let _: String = serde_json::from_str(descriptor).unwrap();
        }
    }
}

#[test]
fn scalar_equality_and_get_or_keep_their_semantics() {
    for (source, kinds) in [
        ("(= {} null)", "object and null"),
        ("(= null {})", "null and object"),
        ("(= [] [])", "array and array"),
        ("(= [] {})", "array and object"),
    ] {
        let failure = err(source);
        assert!(failure.contains(kinds), "{failure}");
        assert!(failure.contains("selected scalar fields"), "{failure}");
    }
    assert_eq!(
        ok("(list (= null null) (= 1 \"1\") (= 9007199254740993 9007199254740993))"),
        "[true,false,true]"
    );
    assert_eq!(
        ok(
            r#"(list (get-or {} "x" 7) (get-or {"x":null} "x" 7) (get-or [] -1 7) (get-or [] 0.5 7))"#
        ),
        "[7,null,7,7]"
    );
    assert!(err(r#"(get-or null "x" 7)"#).contains("got null and string"));
}

#[test]
fn synthetic_response_extracts_nested_fields() {
    let source =
        r#"(let reply (call "lookup" {}) (get reply "data" "issue" "fields" "description"))"#;
    for data in [
        Data::FromText,
        Data::Value(json!({"issue":{"fields":{"description":"example"}}})),
    ] {
        let mut host = Fake {
            replies: vec![Ok(Reply {
                text: r#"{"issue":{"fields":{"description":"example"}}}"#.into(),
                data,
            })],
            ..Fake::default()
        };
        assert_eq!(
            eval_with(source, &defaults(), &mut host).unwrap(),
            "\"example\""
        );
        assert_eq!(host.calls.len(), 1);
    }
}

#[test]
fn num_reads_numeric_text() {
    for (text, want) in [
        ("05", "5"),
        ("0031", "31"),
        ("000", "0"),
        ("-12.50", "-12.5"),
        ("+12.50", "12.5"),
        (" 7 ", "7"),
        ("\t7\n", "7"),
        (".75", "0.75"),
        ("-.5", "-0.5"),
        ("5.", "5"),
        ("-0", "0"),
        ("1e3", "1000"),
        ("1.5E-1", "0.15"),
        ("-2e+2", "-200"),
    ] {
        assert_eq!(ok(&format!("(num {text:?})")), want, "{text:?}");
        assert_eq!(ok(&format!("(num {text:?} 99)")), want, "{text:?}");
    }
    assert_eq!(ok("(num -1.5)"), "-1.5");
    assert_eq!(
        ok(r#"(sum x [1 "2" " 3 " null "n/a" ".5" "+1.5" {"a":1}] (num x 0))"#),
        "8"
    );
}

#[test]
fn sum_names_the_big_integer_limit() {
    let error = err(r#"(sum x ["9007199254740993"] (num x))"#);
    assert!(error.contains("beyond 2^53"), "{error}");
}

#[test]
fn num_rejects_what_it_cannot_read_unless_given_a_default() {
    for text in [
        "", " ", "n/a", "--", "-", "+", ".", "+.", "1.2.3", "e5", "1e", "1e+", "1e5.5", "1e999",
        "0x10", "1,000", "1 2", "+-1", "NaN", "inf", "Infinity", "١٢",
    ] {
        let error = err(&format!("(num {text:?})"));
        assert!(error.contains(&format!("{text:?}")), "{error}");
        assert_eq!(ok(&format!("(num {text:?} 0)")), "0", "{text:?}");
    }
    for (value, kind) in [
        ("null", "null"),
        ("true", "boolean"),
        ("[1]", "array"),
        (r#"{"a":1}"#, "object"),
    ] {
        let error = err(&format!("(num {value})"));
        assert!(error.contains(kind), "{error}");
        assert_eq!(ok(&format!("(num {value} -1)")), "-1", "{value}");
    }
    assert_eq!(ok(r#"(num "x" null)"#), "null");

    // the diagnostic quotes an excerpt, not the whole input.
    let long = err(&format!("(num {:?})", "x".repeat(10_000)));
    assert!(long.contains("[truncated]") && long.len() < 1024, "{long}");
    let beyond_range = format!("{:?}", "1".repeat(400));
    assert!(err(&format!("(num {beyond_range})")).contains("111"));
    assert_eq!(ok(&format!("(num {beyond_range} 0)")), "0");

    assert!(err("(num)").contains("(num value [default])"));
    assert!(err("(num 1 2 3)").contains("(num value [default])"));
}

#[test]
fn num_keeps_integers_beyond_two_to_the_53_exact() {
    for (source, want) in [
        (r#"(num "9007199254740993")"#, "9007199254740993"),
        (r#"(num "+0009007199254740993")"#, "9007199254740993"),
        (r#"(num " -9007199254740993 ")"#, "-9007199254740993"),
        (r#"(num "9007199254740991")"#, "9007199254740991"),
        ("(num 9007199254740993)", "9007199254740993"),
        ("(num 9007199254740993 0)", "9007199254740993"),
        (r#"(= (num "9007199254740993") 9007199254740993)"#, "true"),
        (r#"(= (num "9007199254740993") 9007199254740992)"#, "false"),
    ] {
        assert_eq!(ok(source), want, "{source}");
    }
    assert!(err(r#"(+ (num "9007199254740993") 1)"#).contains("exact tokens"));
}

#[test]
fn num_default_covers_bad_input_only() {
    // exhausting a budget still stops, and a recipe is not bad input.
    let limits = limited(|l| l.bytes = 3);
    let error = eval_with(r#"(num "12345" 0)"#, &limits, &mut Fake::default()).unwrap_err();
    assert!(error.message.contains("data bytes"), "{error}");
    let error = err(r#"(num (defer "read_file" {"path":"a"}) 0)"#);
    assert!(error.contains("unresolved recipe"), "{error}");
}

#[test]
fn floor_and_ceil_round_toward_their_infinities() {
    for (source, want) in [
        ("(floor 2.5)", "2"),
        ("(floor -2.5)", "-3"),
        ("(floor 5)", "5"),
        ("(ceil 2.5)", "3"),
        ("(ceil -2.5)", "-2"),
        ("(ceil 5)", "5"),
        ("(floor -0.5)", "-1"),
        ("(ceil -0.5)", "0"),
        ("(= (floor 1e300) 1e300)", "true"),
        // an exact integer token is its own floor, not a rounding error.
        ("(floor 9007199254740993)", "9007199254740993"),
        ("(ceil -9007199254740993)", "-9007199254740993"),
        // the results index arrays, including the negative zero from ceil.
        ("(get [10 20 30] (floor (/ 3 2)))", "20"),
        ("(get [10 20 30] (ceil -0.5))", "10"),
    ] {
        assert_eq!(ok(source), want, "{source}");
    }
    for form in ["floor", "ceil"] {
        for (value, kind) in [(r#""1""#, "string"), ("null", "null"), ("[1]", "array")] {
            let error = err(&format!("({form} {value})"));
            assert!(
                error.contains(&format!("{form} needs a number, not {kind}")),
                "{error}"
            );
        }
        assert!(err(&format!("({form} 1 2)")).contains(&format!("({form} number)")));
    }
}

#[test]
fn flatten_removes_one_level_and_keeps_other_items() {
    assert_eq!(
        ok(r#"(flatten [[1 2] 3 [] [[4]] {"a":[5]} null "s"])"#),
        r#"[1,2,3,[4],{"a":[5]},null,"s"]"#
    );
    assert_eq!(ok("(flatten [])"), "[]");
    assert_eq!(ok("(flatten [[] []])"), "[]");
    assert!(err("(flatten 1)").contains("flatten needs an array, not number"));
    assert!(err(r#"(flatten {"a":[1]})"#).contains("flatten needs an array, not object"));
    assert!(err("(flatten [] [])").contains("(flatten array)"));
    // a recipe inside stays unresolved rather than escaping as concrete data.
    let error = err(r#"(flatten [[(defer "read_file" {"path":"a"})]])"#);
    assert!(error.contains("unresolved recipe"), "{error}");
}

fn steps_limited(source: &str, steps: u64) -> std::result::Result<String, Error> {
    eval_with(source, &limited(|l| l.steps = steps), &mut Fake::default())
}

#[test]
fn flatten_charges_inner_items_to_the_budgets() {
    // the outer array is short, so only the inner items can charge these.
    let build = format!(r#"(split "{}" ",")"#, vec!["x"; 16_000].join(","));
    let program = format!("(let a {build} (len (flatten [a a a a])))");
    assert_eq!(
        steps_limited(&format!("(let a {build} (len a))"), 3000).unwrap(),
        "16000"
    );
    let error = steps_limited(&program, 3000).unwrap_err();
    assert!(error.message.contains("steps"), "{error}");

    let limits = limited(|l| l.values = 40);
    let shared = "(let a [1 2 3 4 5 6 7 8] (flatten [a a a a a a a a]))";
    let error = eval_with(shared, &limits, &mut Fake::default()).unwrap_err();
    assert!(error.message.contains("values"), "{error}");
}

#[test]
fn join_builds_strings_and_rejects_everything_else() {
    for (source, want) in [
        (r#"(join ["a" "b" "c"] ", ")"#, r#""a, b, c""#),
        (r#"(join ["a" "b"] "")"#, r#""ab""#),
        (r#"(join ["北" "" "京"] "-")"#, r#""北--京""#),
        (r#"(join ["a"] ",")"#, r#""a""#),
        (r#"(join [] ",")"#, r#""""#),
    ] {
        assert_eq!(ok(source), want, "{source}");
    }
    for (source, message) in [
        (r#"(join ["a" 1] ",")"#, "item 1 is number"),
        (r#"(join [null] ",")"#, "item 0 is null"),
        (r#"(join [["a"]] ",")"#, "item 0 is array"),
        (r#"(join ["a" 9007199254740993] ",")"#, "item 1 is number"),
        (
            r#"(join [(defer "read_file" {"path":"a"})] ",")"#,
            "unresolved recipe",
        ),
        (r#"(join "abc" ",")"#, "got string and string"),
        (r#"(join ["a"] 1)"#, "got array and number"),
        (r#"(join ["a"])"#, "(join strings separator)"),
    ] {
        let error = err(source);
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn join_is_linear_and_charges_what_it_builds() {
    let parts = format!(r#"(split "{}" ",")"#, vec!["x"; 16_000].join(","));
    let fold = format!(r#"(reduce acc "" part {parts} (concat acc part))"#);
    assert!(err(&fold).contains("data bytes"));
    assert_eq!(ok(&format!(r#"(len (join {parts} ""))"#)), "16000");

    let tight = limited(|l| l.bytes = 4);
    let error = eval_with(r#"(join ["ab" "cd"] "-")"#, &tight, &mut Fake::default()).unwrap_err();
    assert!(error.message.contains("data bytes"), "{error}");

    // a one-item array holding a long string: only the bytes can charge steps.
    let long = "x".repeat(32_000);
    assert_eq!(
        steps_limited(&format!("(len {long:?})"), 100).unwrap(),
        "32000"
    );
    let error = steps_limited(&format!(r#"(let s {long:?} (len (join [s s s] "")))"#), 100);
    assert!(error.unwrap_err().message.contains("steps"));
}

#[test]
fn variables_may_share_a_new_form_name() {
    assert_eq!(
        ok(r"(let num 1 floor 2 ceil 3 flatten 4 join 5 (+ num floor ceil flatten join))"),
        "15"
    );
    assert_eq!(ok("(map num [1 2] (* num 2))"), "[2,4]");
    // heads always name forms, so the variable does not hide the form.
    assert_eq!(ok(r#"(let num "4" (num num))"#), "4");
    // a missing ) names the real mistake, as for other fixed-arity forms.
    let error = err("(let rows [[1]] (flatten rows (len rows)");
    assert!(error.contains("(flatten ...) has 2 arguments"), "{error}");
}

#[test]
fn scans_stop_at_the_limit_without_a_loop() {
    // each scan charges 1250 steps, past the poll interval.
    let long = "x".repeat(20_000);
    let scans =
        format!(r#"(let s {long:?} (do (contains s "y") (contains s "y") (call "t" {{}}) 1))"#);
    let mut host = Fake::default();
    let limits = limited(|l| l.steps = 2000);
    let failure = eval_with(&scans, &limits, &mut host).unwrap_err();
    assert!(failure.message.contains("steps"), "{failure}");
    assert!(host.calls.is_empty(), "a call ran on a spent budget");

    // no back edge follows these, so only the charge itself can notice cancel.
    for op in [r#"(contains s "y")"#, "(= s t)", "(len (concat s t))"] {
        let source = format!("(let s {long:?} t {long:?} {op})");
        let program = Program::compile(&source, &defaults()).unwrap();
        let failure = program
            .run(&mut Fake::default(), &AtomicBool::new(true))
            .unwrap_err();
        assert_eq!(failure.message, "cancelled", "{op}");
    }
}

#[test]
fn comparing_strings_charges_their_length() {
    const OPS: [&str; 8] = [
        "(len (sort-by x xs u))",
        "(len (keys (group-by x xs u)))",
        "(contains (map x xs u) v)",
        "(sum x xs (if (< u v) 1 0))",
        "(sum x xs (if (has o v) 1 0))",
        "(sum x xs (get-or o v 1))",
        "(sum x xs (get o u))",
        "(len (map x xs (object u 1 v 2)))",
    ];
    let setup = |key: &str| {
        format!(
            r#"(let s {key:?} u (concat s "a") v (concat s "b") o (object u 1) xs (split "{}" ",") "#,
            ",".repeat(200)
        )
    };
    // 1000 steps a compare over 201 passes, against 2000 for the setup.
    let long = setup(&"x".repeat(16_000));
    let short = setup("x");
    for op in OPS {
        let failure = steps_limited(&format!("{long}{op})"), 20_000).unwrap_err();
        assert!(failure.message.contains("steps"), "{op}: {failure}");
        steps_limited(&format!("{short}{op})"), 20_000).unwrap();
    }
    // strings of different lengths are unequal without a scan.
    steps_limited(
        &format!(r#"{long}(contains (map x xs u) (concat u "z")))"#),
        20_000,
    )
    .unwrap();
    // a typical group-by keeps its short keys free of charge.
    let rows = format!(r#"(split "{}" ",")"#, "paid,open,void,".repeat(2000));
    let typical = format!("(len (keys (group-by r {rows} r)))");
    assert_eq!(steps_limited(&typical, 100_000).unwrap(), "4");
}

#[test]
fn copies_charge_the_values_they_retain() {
    let tight = limited(|l| l.values = 50_000);
    let keys: Vec<String> = (0..1000).map(|i| format!("\"k{i}\":0")).collect();
    let passes = format!(r#"(split "{}" ",")"#, ",".repeat(99));
    let copies = format!(
        r#"(let o {{{}}} (len (map x {passes} (assoc o "k" 1))))"#,
        keys.join(",")
    );
    let failure = eval_with(&copies, &tight, &mut Fake::default()).unwrap_err();
    assert!(failure.message.contains("values"), "{failure}");
    let groups = format!(
        r#"(let a (split "{}" ",") (len (map x {passes} (group-by y a "k"))))"#,
        ",".repeat(999)
    );
    let failure = eval_with(&groups, &tight, &mut Fake::default()).unwrap_err();
    assert!(failure.message.contains("values"), "{failure}");
}

#[test]
fn building_an_object_in_a_reduce_is_linear_in_values() {
    let tight = limited(|l| l.values = 20_000);
    let keys: Vec<String> = (0..3000).map(|i| format!("k{i}")).collect();
    let keys = format!(r#"(split "{}" ",")"#, keys.join(","));
    for body in [
        "(assoc a k 1)",
        "(let n (len k) (assoc a k n))",
        "(if (has a k) a (assoc a k 1))",
        "(if (= k \"\") (assoc a k 0) (assoc a k 1))",
        "(assoc a k (+ 1 (get-or a k 0)))",
    ] {
        let source = format!("(len (reduce a {{}} k {keys} {body}))");
        let result = eval_with(&source, &tight, &mut Fake::default());
        assert_eq!(result.unwrap(), "3000", "{body}");
    }
}

#[test]
fn released_debugger_value_cannot_be_encoded() {
    use crate::value::{Value, encode_within, show};
    let released = Value::Released;
    assert_eq!(show(&released, 64), "<released>");
    let mut out = String::new();
    assert!(encode_within(&released, &mut out, 64).is_err());
    assert_eq!(out, "");
    let nested = Value::array(vec![released]).unwrap();
    assert!(encode_within(&nested, &mut out, 64).is_err());
}

#[test]
fn building_an_object_through_a_function_is_linear_in_values() {
    let keys = (0..2000).map(|i| format!("k{i}")).collect::<Vec<_>>();
    let keys = format!(r#"(split "{}" ",")"#, keys.join(","));
    assert_eq!(
        ok(&format!("(len (reduce a {{}} k {keys} (assoc a k 1)))")),
        "2000"
    );
    assert_eq!(
        ok(&format!(
            "(defn add (o k) (let n (len k) (if (> n 0) (assoc o k 1) o))) \
             (len (reduce a {{}} k {keys} (add a k)))"
        )),
        "2000"
    );
}

#[test]
fn concrete_assoc_does_not_rescan_unchanged_entries() {
    crate::value::OBJECT_METADATA_SCANS.set(0);
    assert_eq!(
        ok(r#"(reduce o {} k ["b" "a" "c" "b"] (assoc o k 1))"#),
        r#"{"a":1,"b":1,"c":1}"#
    );
    assert_eq!(crate::value::OBJECT_METADATA_SCANS.get(), 1); // the empty seed
}

#[test]
fn assoc_keeps_exact_collection_depth() {
    let nest = "(defn nest (n) (if (= n 0) 0 [(nest (- n 1))]))";
    assert_eq!(
        ok(&format!(
            r#"{nest} [(assoc (assoc {{}} "deep" (nest 127)) "deep" 0)]"#
        )),
        r#"[{"deep":0}]"#
    );
    for body in [
        r#"(assoc {} "deep" (nest 128))"#,
        r#"[(assoc (assoc {} "deep" (nest 127)) "shallow" 0)]"#,
        r#"[(assoc (assoc (assoc {} "a" (nest 127)) "b" (nest 127)) "a" 0)]"#,
    ] {
        assert!(err(&format!("{nest} {body}")).contains("values nest deeper than 128 levels"));
    }
}

#[test]
fn assoc_preserves_and_clears_unresolved_recipes() {
    let inserted = r#"(assoc {} "a" [(defer "read_file" {})])"#;
    let one_left = format!(r#"(assoc (assoc {inserted} "b" (defer "read_file" {{}})) "a" 0)"#);
    for form in [inserted, one_left.as_str()] {
        assert!(err(form).contains("unresolved recipe"));
    }
    assert_eq!(
        ok(&format!(r#"(assoc {one_left} "b" 1)"#)),
        r#"{"a":0,"b":1}"#
    );
    let mut host = DeferredFake::default();
    let resolved = format!(r#"(get (resolve {one_left}) "b" "data" "id")"#);
    assert_eq!(eval_with(&resolved, &defaults(), &mut host).unwrap(), "1");
    assert_eq!(host.batches.len(), 1);
    assert_eq!(host.batches[0].len(), 1);
}

#[test]
fn assoc_leaves_other_holders_of_the_object_alone() {
    for (source, want) in [
        (
            r#"(defn add (o) (assoc o "b" 2))
               (let o {"a":1} updated (add o) [o updated])"#,
            r#"[{"a":1},{"a":1,"b":2}]"#,
        ),
        (
            r#"(let o {"a":1} r (reduce acc o k ["b" "c"] (assoc acc k 1)) [o r])"#,
            r#"[{"a":1},{"a":1,"b":1,"c":1}]"#,
        ),
        (
            r#"(let o {"a":1} p (assoc o "b" 2) q (assoc o "c" 3) [o p q])"#,
            r#"[{"a":1},{"a":1,"b":2},{"a":1,"c":3}]"#,
        ),
        (
            r#"(reduce acc {"h":[]} k ["b" "c"] (let held [acc] (assoc acc k (len (get held 0)))))"#,
            r#"{"b":1,"c":2,"h":[]}"#,
        ),
        (
            r#"(get (reduce s {"o":{} "h":[]} k ["b" "c"] (let o (assoc (get s "o") k 1) {"o":o "h":(concat (get s "h") [o])})) "h")"#,
            r#"[{"b":1},{"b":1,"c":1}]"#,
        ),
        // the array holds the object through the iteration that rebinds it.
        (
            r#"(let xs [{"a":1}] (reduce acc 0 x xs (let x (assoc x "b" 2) [(get xs 0) x])))"#,
            r#"[{"a":1},{"a":1,"b":2}]"#,
        ),
    ] {
        assert_eq!(ok(source), want, "{source}");
    }
}

#[test]
fn slice_charges_what_it_copies() {
    let rows = format!(r#"(split "{}" ",")"#, ",".repeat(5999));
    let window = format!("(let a {rows} (sum i a (len (slice a 0 1))))");
    assert_eq!(steps_limited(&window, 200_000).unwrap(), "6000");
    let copy = format!("(let a {rows} (sum i (slice a 0 100) (len (slice a 0 6000))))");
    assert!(
        steps_limited(&copy, 200_000)
            .unwrap_err()
            .message
            .contains("steps")
    );
    let long = "x".repeat(32_000);
    let text = format!("(let s {long:?} (sum i {rows} (len (slice s 0 3200))))");
    assert!(
        steps_limited(&text, 200_000)
            .unwrap_err()
            .message
            .contains("steps")
    );
}

#[test]
fn str_charges_nested_values() {
    let a = format!(r#"(split "{}" ",")"#, ",".repeat(999));
    let nested = format!("(let a {a} (len (str [a a a a])))");
    assert!(
        steps_limited(&nested, 3000)
            .unwrap_err()
            .message
            .contains("steps")
    );
    // a string is already its own text.
    let long = "x".repeat(32_000);
    assert_eq!(
        steps_limited(&format!("(len (str {long:?}))"), 100).unwrap(),
        "32000"
    );
}

#[test]
fn big_tokens_are_numbers_to_every_numeric_form() {
    const BIG: &str = "9007199254740993";
    for (source, want) in [
        (format!("(round {BIG})"), BIG),
        (format!("(round {BIG} 2)"), BIG),
        (format!(r#"(get-or [1] {BIG} "f")"#), r#""f""#),
        (format!(r#"(get-or [1] -{BIG} "f")"#), r#""f""#),
        (format!("(has [1] {BIG})"), "false"),
        (format!("(has [1] -{BIG})"), "false"),
        (format!("(slice [1 2] 0 {BIG})"), "[1,2]"),
        (format!("(slice [1 2] {BIG})"), "[]"),
        (format!(r#"(slice "ab" 1 {BIG})"#), r#""b""#),
    ] {
        assert_eq!(ok(&source), want, "{source}");
    }
    assert!(err(&format!("(round {BIG} 99)")).contains("integer from 0 to 15"));
    assert!(err(&format!("(slice [1] -{BIG})")).contains("non-negative"));
    assert!(err(r#"(slice [1] "0")"#).contains("numeric start and end"));
    assert!(err(&format!("(get [1] {BIG})")).contains("outside an array"));
    assert!(err(&format!("(sort-by x [{BIG} 1] x)")).contains("beyond 2^53"));
}

#[test]
fn a_float_against_a_big_token_stays_exact_and_charged() {
    // 2^53 is both a float and a token; 1e30 is not exactly the decimal 1 and 30 zeros.
    assert_eq!(ok("(= 9007199254740992.0 9007199254740992)"), "true");
    assert_eq!(ok("(= -9007199254740992.0 -9007199254740992)"), "true");
    assert_eq!(ok("(= 9007199254740991 9007199254740993)"), "false");
    assert_eq!(ok("(= 9007199254740994.0 9007199254740993)"), "false");
    let exact = "1000000000000000019884624838656";
    assert_eq!(ok(&format!("(= 1e30 {exact})")), "true");
    assert_eq!(ok(&format!("(= 1e30 1{})", "0".repeat(30))), "false");
    assert_eq!(ok(&format!("(contains [1e30] {exact})")), "true");
    // parsing to the same float is what makes the exact check run.
    let token = format!("1{}", "0".repeat(308));
    let rows = format!(r#"(split "{}" ",")"#, ",".repeat(999));
    let scan = format!("(sum i {rows} (if (= 1e308 {token}) 1 0))");
    assert!(
        steps_limited(&scan, 100_000)
            .unwrap_err()
            .message
            .contains("steps")
    );
    let scan = format!("(contains (map i {rows} 1e308) {token})");
    assert!(
        steps_limited(&scan, 100_000)
            .unwrap_err()
            .message
            .contains("steps")
    );
}

#[test]
fn round_keeps_digits_a_scaled_float_loses() {
    for (source, want) in [
        ("(round 41.529 14)", "41.529"),
        ("(round 36.52 14)", "36.52"),
        ("(round 6404999311561.564 2)", "6404999311561.56"),
        ("(round 2.5 0)", "3"),
        ("(round 17592186044416.5 0)", "17592186044417"),
        ("(round 0.125 2)", "0.13"),
        ("(round -0.125 2)", "-0.13"),
    ] {
        assert_eq!(ok(source), want, "{source}");
    }
}

#[test]
fn a_backslash_before_a_raw_line_break_is_rejected() {
    for raw in ["\n", "\r", "\t"] {
        let error = err(&format!("(len \"a\\{raw}b\")"));
        assert!(error.contains("backslash"), "{error}");
    }
    // an escaped backslash is complete, so what follows means itself.
    assert_eq!(ok("(len \"a\\\\\nb\")"), "4");
    assert_eq!(ok(r#"(len "a\nb")"#), "3");
}

#[test]
fn encoding_stops_inside_a_string_at_the_limit() {
    // each byte encodes to six, so a whole string overshoots far past the limit.
    let text = "\u{1}".repeat(1 << 20);
    let key: std::rc::Rc<str> = std::rc::Rc::from(text.as_str());
    for encoded in [
        value::Value::str(&text),
        value::Value::object(vec![(key, value::Value::Null)]).unwrap(),
    ] {
        let mut out = String::new();
        assert!(value::encode_within(&encoded, &mut out, 1024).is_err());
        assert!(out.len() < 2048, "{}", out.len());
    }
}

#[test]
fn reply_text_too_deep_for_the_envelope_has_no_data() {
    let data = |depth: usize| {
        let text = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        let mut host = Fake::default();
        host.replies.push(Ok(Reply {
            text,
            data: Data::FromText,
        }));
        eval_with(
            r#"(= (get (call "t" {}) "data") null)"#,
            &defaults(),
            &mut host,
        )
    };
    for depth in [128, 129] {
        assert_eq!(data(depth).unwrap(), "true", "depth {depth}");
    }
    assert!(data(127).unwrap_err().message.contains("not comparable"));
}

#[test]
fn functions_are_named_and_called_by_name() {
    assert_eq!(ok("(defn double (n) (* n 2)) (double 21)"), "42");
    assert_eq!(
        ok("(defn pair (a b) [a b]) (pair 1 (pair 2 3))"),
        "[1,[2,3]]"
    );
    assert_eq!(ok("(defn seven () 7) (+ (seven) 1)"), "8");
    // models write Clojure's bracketed parameters.
    assert_eq!(ok("(defn add [a b] (+ a b)) (add 1 2)"), "3");
    assert_eq!(ok("(defn none [] 1) (none)"), "1");
    // a written (list a b) names three parameters, not two.
    assert!(err("(defn f (list a b) a) (f 1 2)").contains("(f list a b); got 2 arguments"));
}

#[test]
fn functions_recurse_and_call_each_other_in_any_order() {
    assert_eq!(
        ok("(defn fact (n) (if (<= n 1) 1 (* n (fact (- n 1))))) (fact 10)"),
        "3628800"
    );
    assert_eq!(
        ok("(defn even (n) (if (= n 0) true (odd (- n 1))))
            (defn odd (n) (if (= n 0) false (even (- n 1))))
            [(even 10) (odd 10)]"),
        "[true,false]"
    );
    // a walk over nested data, which no iteration form reaches.
    assert_eq!(
        ok(r#"(defn depth (v)
                (if (= (type v) "array")
                    (+ 1 (reduce most 0 item v (let d (depth item) (if (> d most) d most))))
                    0))
              (depth [1 [2 [3 [4]]] [5]])"#),
        "4"
    );
}

#[test]
fn a_function_sees_only_its_parameters() {
    let error = eval("(defn f (a) (+ a outer)) (let outer 1 (f 2))").unwrap_err();
    assert_eq!(
        error.message,
        "unknown variable outer; f sees only its parameters, so add outer to them and pass it in"
    );
    assert_eq!(error.at, Some((1, 18)));
    // a variable may share a function's name, as it may a form's.
    assert_eq!(ok("(defn f (f) (+ f 1)) (let f 2 (f f))"), "3");
}

#[test]
fn a_call_keeps_its_callers_locals() {
    // the callee's loops, bindings and in-place assoc work in its own window.
    assert_eq!(
        ok(r#"(defn count (words)
                (reduce seen {} w words (assoc seen w (+ (get-or seen w 0) 1))))
              (let words ["a" "b" "a"]
                   seen {"kept": true}
                   w "caller"
                   [(count words) seen w (len words)])"#),
        r#"[{"a":2,"b":1},{"kept":true},"caller",3]"#
    );
    assert_eq!(
        ok(
            "(defn sum-to (n) (if (= n 0) 0 (let rest (sum-to (- n 1)) (+ n rest))))
            (map n [1 2 3 4] (let before n total (sum-to n) [before total]))"
        ),
        "[[1,1],[2,3],[3,6],[4,10]]"
    );
}

#[test]
fn iterators_explain_where_the_function_body_goes() {
    for (source, example) in [
        ("(map (fn (x) (* x x)) [1 2 3])", "(map x [1 2 3] (* x x))"),
        ("(filter (lambda (n) (> n 0)) xs)", "(filter n xs (> n 0))"),
        ("(map str [1 2])", "(map item [1 2] (str item))"),
        ("(sum num xs)", "(sum item xs (num item))"),
        (
            r#"(sort-by (fn [x] (get x "title")) rows)"#,
            "(sort-by x rows <expression>)",
        ),
        ("(group-by (fn [x] x) [\n1 2])", "(group-by x <array> x)"),
        (
            "(defn twice (n) (* 2 n)) (sum twice [1 2])",
            "(sum n [1 2] (twice n))",
        ),
    ] {
        let error = eval(source).unwrap_err();
        assert!(error.message.contains(example), "{source}: {error}");
    }
    // a name shared with a function can still be an ordinary binding.
    assert_eq!(ok("(defn f (n) n) (map f [1 2] (f f))"), "[1,2]");
    assert!(err("(defn f (n) n) (let f [1] (map f [2]))").contains("got 2 arguments"));
    assert!(err("(map (fn [x y] x) xs)").contains("got 2 arguments"));
    assert!(err("(map x [1 2])").contains("got 2 arguments"));
}

#[test]
fn function_definitions_are_checked() {
    for (source, message) in [
        ("(defn f (a) a) (f 1 2)", "(f a); got 2 arguments"),
        ("(defn f (a) a) (f)", "(f a); got 0 arguments"),
        (
            "(defn f (a) a) (defn f (b) b) (f 1)",
            "function f is already defined",
        ),
        ("(defn map (a) a) (map 1)", "map is a built-in form"),
        ("(defn f (a a) a) (f 1 2)", "parameter a is listed twice"),
        ("(defn f (a 1) a) (f 1 2)", "parameters are names"),
        ("(defn f a a) (f 1)", "needs a parameter list"),
        ("(defn (a) a) 1", "defn needs a name"),
        ("(defn f (a)) (f 1)", "defn f needs a body"),
        (
            "(defn f (a) a)",
            "ends with one expression after its functions",
        ),
        ("(let x 1 (defn f (a) a))", "it cannot be nested"),
        ("(f 1) (defn f (a) a)", "put every (defn ...) before it"),
        ("(defn f (a) (g a)) (f 1)", "unknown form g"),
    ] {
        let error = err(source);
        assert!(error.contains(message), "{source}: {error}");
    }
    // a missing ) moves the final expression into the body's place.
    let error = err("(defn f (a) (+ a 1) (f 2)");
    assert!(
        error.contains("takes one body, but (f ...) follows it"),
        "{error}"
    );
    // every built-in name is reserved, and nothing else is.
    for name in super::compile::FORMS {
        assert!(
            err(&format!("(defn {name} () 1) 1")).contains("built-in form"),
            "{name}"
        );
        // (list) and (object) are whole programs; the rest fail on their arity.
        let bare = eval(&format!("({name})")).map_or_else(|e| e.message, |_| String::new());
        assert!(!bare.contains("unknown form"), "{name}");
    }
}

#[test]
fn recursion_is_bounded_by_depth_steps_and_live_values() {
    let error = err("(defn down (n) (down (+ n 1))) (down 0)");
    assert!(
        error.contains("calls nest too deep: down was called 1000 calls down"),
        "{error}"
    );
    assert!(error.starts_with("line 1, column 16"), "{error}");
    let limits = limited(|l| l.frames = 3);
    let source = "(defn down (n) (if (= n 0) 0 (down (- n 1)))) (down 2)";
    assert_eq!(
        eval_with(source, &limits, &mut Fake::default()).unwrap(),
        "0"
    );
    let source = "(defn down (n) (if (= n 0) 0 (down (- n 1)))) (down 3)";
    assert!(eval_with(source, &limits, &mut Fake::default()).is_err());
    // each call charges its body. no loop runs here, so only the calls
    // spend steps: 15 of them fit, and 8191 that never nest deeply do not.
    let limits = limited(|l| l.steps = 10_000);
    let tree = |levels: u32| {
        format!("(defn tree (n) (if (= n 0) 1 (+ (tree (- n 1)) (tree (- n 1))))) (tree {levels})")
    };
    assert_eq!(
        eval_with(&tree(3), &limits, &mut Fake::default()).unwrap(),
        "8"
    );
    let error = eval_with(&tree(12), &limits, &mut Fake::default()).unwrap_err();
    assert!(error.message.contains("exceeds 10000 steps"), "{error}");
    // operands left waiting across calls count against the live values.
    let wide = (0..2000)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let source =
        format!("(defn pile (n) (if (= n 0) 0 (len (list {wide} (pile (- n 1)))))) (pile 900)");
    let error = eval(&source).unwrap_err();
    assert!(error.message.contains("calls nest too deep"), "{error}");
}

#[test]
fn a_failure_inside_a_function_names_its_form() {
    let error = eval("(defn pick (row)\n  (get row \"missing\"))\n(pick {\"a\": 1})").unwrap_err();
    assert_eq!(error.at, Some((2, 3)));
    assert!(error.message.contains("missing key"), "{error}");
}

#[test]
fn loops_nested_past_the_eager_frames_collect_their_results() {
    // recursion opens one map per level over the same array, 40 deep: past
    // the depth where a loop stops reserving room for its result up front.
    let source = "(defn nest (xs n) (if (= n 0) 0 (len (map x xs (if (= x 1) (nest xs (- n 1)) 0))))) (nest [1 2 3] 40)";
    assert_eq!(ok(source), "3");
}

/// Answers calls, tolerated tries and deferred reads with every kind of data.
#[derive(Default)]
struct Varied {
    asked: usize,
}
impl Host for Varied {
    fn can_defer(&mut self, name: &str, _from_call: bool) -> Result<bool, String> {
        Ok(reads(name))
    }
    fn call(&mut self, name: &str, _: &str) -> Result<Reply, String> {
        self.asked += 1;
        match name {
            "json" => Ok(Reply {
                text: "cut".into(),
                // an integer past 2^53 keeps its exact token.
                data: Data::Json(r#"{"big":9007199254740993123,"n":1.5}"#.into()),
            }),
            "value" => Ok(Reply {
                text: String::new(),
                data: Data::Value(serde_json::from_str(r#"{"big":18446744073709551617}"#).unwrap()),
            }),
            "text" => Ok(Reply {
                text: "short".into(),
                data: Data::Text("the whole text".into()),
            }),
            "from_text" => Ok(Reply {
                text: "[1,2]".into(),
                data: Data::FromText,
            }),
            other => Err(format!("{other} failed: no such tool")),
        }
    }
    fn try_call(&mut self, name: &str, arguments: &str) -> Result<Result<Reply, String>, String> {
        Ok(self.call(name, arguments))
    }
    fn resolve(&mut self, calls: &[DeferredCall], _: usize) -> Result<Vec<ResolvedReply>, String> {
        self.asked += 1;
        Ok(calls
            .iter()
            .map(|call| ResolvedReply {
                recipe: call.recipe,
                reply: Reply {
                    text: String::new(),
                    data: Data::Value(json!({"path": call.arguments})),
                },
            })
            .collect())
    }
}

const VARIED: &str = r#"(let a (get (call "json" {}) "data")
     b (call "value" {})
     c (call "text" {})
     d (call "from_text" {})
     e (try-call "missing" {"x": 1})
     f (resolve [(defer "read_file" {"path": "p"}) (defer "read_file" {"path": "q"})])
     [a (get b "data" "big") (get c "text") (get d "data") (get e "ok") (get e "text") (len f)])"#;

fn record(source: &str, host: &mut dyn Host) -> (Result<String, Error>, String) {
    let program = Program::compile(source, &defaults()).unwrap();
    let mut log = Vec::new();
    let mut recorder = record::Recorder::new(host, &mut log).unwrap();
    let outcome = program.run(&mut recorder, &AtomicBool::new(false));
    (outcome, String::from_utf8(log).unwrap())
}

#[test]
fn a_replayed_run_repeats_the_recorded_one_without_its_host() {
    let mut host = Varied::default();
    let (first, log) = record(VARIED, &mut host);
    assert_eq!(
        first.as_deref().unwrap(),
        r#"[{"big":9007199254740993123,"n":1.5},18446744073709551617,"the whole text",[1,2],false,"missing failed: no such tool",2]"#
    );
    assert_eq!(host.asked, 6);
    // the header, five calls, two answers to defer and one resolve.
    assert_eq!(log.lines().count(), 9, "{log}");
    assert_eq!(log.lines().next(), Some(r#"{"recording":1}"#));
    let mut replay = record::Replay::parse(&log).unwrap();
    let again = eval_with(VARIED, &defaults(), &mut replay);
    assert_eq!(again, first);
    assert_eq!(replay.unused(), 0);
    // a failure replays as the same failure.
    let failing = r#"(do (call "json" {}) (call "missing" {}))"#;
    let (first, log) = record(failing, &mut Varied::default());
    let mut replay = record::Replay::parse(&log).unwrap();
    assert_eq!(eval_with(failing, &defaults(), &mut replay), first);
    assert!(first.unwrap_err().message.contains("no such tool"));
}

#[test]
fn a_recording_answers_only_the_run_that_made_it() {
    let (_, log) = record(r#"(call "json" {"a": 1})"#, &mut Varied::default());
    let replay = record::Replay::parse(&log).unwrap();
    for (source, message) in [
        (
            r#"(call "json" {"a": 2})"#,
            r#"the recording diverges at event 1: the program made call json {"a":2}, but the recording has call json {"a":1}; record it again"#,
        ),
        (
            r#"(do (call "json" {"a": 1}) (call "json" {"a": 1}))"#,
            r#"the recording ends after 1 events, but the program made call json {"a":1}; record it again"#,
        ),
        // a try may continue past its tool's failure, never past a divergence.
        (
            r#"(get (try-call "json" {"a": 1}) "ok")"#,
            r#"the recording diverges at event 1: the program made try-call json {"a":1}, but the recording has call json {"a":1}; record it again"#,
        ),
    ] {
        let error = eval_with(source, &defaults(), &mut replay.rewound()).unwrap_err();
        assert_eq!(error.message, message);
    }
    // a run that asks for less leaves events unused.
    let mut short = replay.rewound();
    assert_eq!(eval_with("1", &defaults(), &mut short).unwrap(), "1");
    assert_eq!(short.unused(), 1);
    for (text, message) in [
        ("", "not a recording"),
        (
            r#"{"call":{"name":"a","arguments":"{}"},"error":"x"}"#,
            "not a recording",
        ),
        ("{\"recording\":2}", "not a recording"),
        (
            "{\"recording\":1}\n{\"error\":\"x\"}",
            "recording line 2: expected one request and one outcome",
        ),
        (
            "{\"recording\":1}\n{\"surprise\":1}",
            "recording line 2: unknown field",
        ),
    ] {
        let error = record::Replay::parse(text).unwrap_err();
        assert!(error.contains(message), "{text}: {error}");
    }
}

/// Answers every call with an object whose only key is one that `serde_json`
/// reserves: read back from text, the object becomes a number.
struct Reserved(&'static str);
impl Host for Reserved {
    fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
        let mut object = serde_json::Map::new();
        object.insert(self.0.into(), json!("123"));
        Ok(Reply {
            text: String::new(),
            data: Data::Value(json!([{"row": object}])),
        })
    }
}

/// Answers with a string that only mentions a reserved key.
struct Mentions;
impl Host for Mentions {
    fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
        Ok(Reply {
            text: String::new(),
            data: Data::Value(json!({"content": "$serde_json::private::Number"})),
        })
    }
}

#[test]
fn a_reply_a_recording_would_read_back_changed_stops_the_recorded_run() {
    let source = r#"(get (call "read_file" {}) "data" 0 "row")"#;
    for key in [
        "$serde_json::private::Number",
        "$serde_json::private::RawValue",
    ] {
        let text = format!(r#"{{"{key}":"123"}}"#);
        let read_back: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(read_back, json!(123));
        let live = eval_with(source, &defaults(), &mut Reserved(key)).unwrap();
        assert_eq!(live, text);
        let (recorded, log) = record(source, &mut Reserved(key));
        let error = recorded.unwrap_err().message;
        assert!(error.contains("cannot be recorded"), "{error}");
        // and nothing of the reply is left for a replay to read back.
        assert_eq!(log, "{\"recording\":1}\n");
    }
    // the same text as a value, not a key, is data like any other.
    let source = r#"(get (call "read_file" {}) "data" "content")"#;
    let (first, log) = record(source, &mut Mentions);
    let mut replay = record::Replay::parse(&log).unwrap();
    assert_eq!(eval_with(source, &defaults(), &mut replay), first);
    assert_eq!(first.unwrap(), r#""$serde_json::private::Number""#);
}

#[test]
fn a_recording_that_is_not_well_formed_is_refused_whole() {
    let call = r#""call":{"name":"a","arguments":"{}"}"#;
    for (text, message) in [
        // a first line that is more than the version would lose its event.
        (
            format!(r#"{{"recording":1,{call},"error":"lost"}}"#),
            "not a recording",
        ),
        (
            format!("{{\"recording\":1}}\n{{\"recording\":1,{call},\"error\":\"x\"}}"),
            "recording line 2: only the first line names the version",
        ),
        // an outcome its request cannot have.
        (
            format!("{{\"recording\":1}}\n{{{call},\"failed\":\"x\"}}"),
            "recording line 2: a call ends in reply or error",
        ),
        (
            format!("{{\"recording\":1}}\n{{{call},\"replies\":[]}}"),
            "recording line 2: a call ends in reply or error",
        ),
        (
            "{\"recording\":1}\n{\"resolve\":[],\"reply\":{\"text\":\"\"}}".to_owned(),
            "recording line 2: a resolve ends in replies or error",
        ),
        // a misspelled field inside a reply is not silently dropped.
        (
            format!(
                "{{\"recording\":1}}\n{{{call},\"reply\":{{\"text\":\"\",\"dtaa\":{{\"value\":42}}}}}}"
            ),
            "recording line 2: unknown field `dtaa`",
        ),
        // a line cut short, as a run that died mid-write leaves it.
        (
            format!("{{\"recording\":1}}\n{{{call},\"reply\":{{\"te"),
            "recording line 2: EOF",
        ),
    ] {
        let error = record::Replay::parse(&text).unwrap_err();
        assert!(error.contains(message), "{text}: {error}");
    }
}

#[test]
fn a_parameter_list_is_names_whatever_they_spell() {
    // len takes one argument, but here it is a parameter beside two others.
    assert_eq!(ok("(defn f (len x y) (+ len x y))\n(f 1 2 3)"), "6");
    // the end of the source closes the call; the list is still only names.
    assert_eq!(ok("(defn f (len x y) (+ len x y))\n(f 1 2 3"), "6");
    assert_eq!(ok("(defn f [get a] (+ get a))\n(f 1 2"), "3");
    // a body is still read for the closer it lost.
    let error = err("(defn f (xs) (len xs (+ 1 2)))\n(f [1]");
    assert!(error.contains("(len ...) has 2 arguments"), "{error}");
}

/// Answers with data nested as deep as a program may hold it.
struct Deep(usize);
impl Host for Deep {
    fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
        let mut data = json!(0);
        for _ in 0..self.0 {
            data = serde_json::Value::Array(vec![data]);
        }
        Ok(Reply {
            text: String::new(),
            data: Data::Value(data),
        })
    }
}

#[test]
fn a_recording_holds_only_what_reads_back_as_it_was_written() {
    let source = r#"(type (get (call "x" {}) "data"))"#;
    // the reader nests less deep than a program's values may.
    assert_eq!(
        eval_with(source, &defaults(), &mut Deep(126)).unwrap(),
        r#""array""#
    );
    let (recorded, log) = record(source, &mut Deep(126));
    let error = recorded.unwrap_err().message;
    assert!(error.contains("cannot be recorded"), "{error}");
    assert_eq!(log, "{\"recording\":1}\n");
    // shallower data records, and replays as it ran.
    let (first, log) = record(source, &mut Deep(100));
    let mut replay = record::Replay::parse(&log).unwrap();
    assert_eq!(eval_with(source, &defaults(), &mut replay), first);
    // a recording the recorder did not write: its object would read back
    // as the number 123.
    let old = concat!(
        "{\"recording\":1}\n",
        r#"{"call":{"name":"x","arguments":"{}"},"reply":{"text":"","data":{"value":{"a":[{ "$serde_json::private::Number" : "123"}]}}}}"#
    );
    let error = record::Replay::parse(old).unwrap_err();
    assert!(
        error.contains("recording line 2") && error.contains("$serde_json::private::Number"),
        "{error}"
    );
    // a key is matched after its escapes, as the reader matches it.
    let escaped = old.replace("$serde_json", "\\u0024serde_json");
    let error = record::Replay::parse(&escaped).unwrap_err();
    assert!(error.contains("$serde_json::private::Number"), "{error}");
    // a reserved key that does not open its object is a key like any other.
    let later = old.replace("{ \"$serde", "{\"!\":1, \"$serde");
    assert_ne!(later, old);
    record::Replay::parse(&later).unwrap();
    // the same text inside a string is data.
    let quoted = concat!(
        "{\"recording\":1}\n",
        r#"{"call":{"name":"x","arguments":"{}"},"reply":{"text":"{\"$serde_json::private::Number\":\"123\"}","data":{"json":"{\"$serde_json::private::RawValue\":\"1\"}"}}}"#
    );
    record::Replay::parse(quoted).unwrap();
}

#[test]
fn a_defer_the_host_refused_is_refused_again_by_its_recording() {
    // the host defers reads; the program asks it to defer an effect after a read.
    let source = r#"(let a (call "text" {}) (resolve [(defer "shell" {"command": "x"})]))"#;
    let (first, log) = record(source, &mut Varied::default());
    let error = first.clone().unwrap_err().message;
    assert!(error.contains("defer supports only"), "{error}");
    assert_eq!(
        log.lines().last(),
        Some(r#"{"defer":"shell","allowed":false}"#),
        "{log}"
    );
    let mut replay = record::Replay::parse(&log).unwrap();
    assert_eq!(eval_with(source, &defaults(), &mut replay), first);
    assert_eq!(replay.unused(), 0);
    assert!(!replay.diverged());
    // a defer the host allowed is recorded too, each time it is asked.
    let (_, log) = record(VARIED, &mut Varied::default());
    assert_eq!(
        log.matches(r#"{"defer":"read_file","allowed":true}"#)
            .count(),
        2,
        "{log}"
    );
    // a program that no longer makes the refused defer left its line unread.
    let changed = r#"(let a (call "text" {}) 1)"#;
    let mut replay = record::Replay::parse(&log_of_refusal()).unwrap();
    assert_eq!(eval_with(changed, &defaults(), &mut replay).unwrap(), "1");
    assert_eq!(replay.unused(), 1);
    // and one that makes a call there is told what the recording holds.
    let changed = r#"(let a (call "text" {}) (call "text" {}))"#;
    let mut replay = record::Replay::parse(&log_of_refusal()).unwrap();
    let error = eval_with(changed, &defaults(), &mut replay)
        .unwrap_err()
        .message;
    assert!(
        error.contains("the recording has defer of shell"),
        "{error}"
    );
    // a line holds a defer's answer and nothing else.
    for (row, message) in [
        (
            r#"{"defer":"shell"}"#,
            "expected one request and one outcome",
        ),
        (
            r#"{"defer":"shell","failed":"x"}"#,
            "a defer ends in allowed or error",
        ),
        (
            r#"{"call":{"name":"a","arguments":"{}"},"allowed":true}"#,
            "a call ends in reply or error",
        ),
    ] {
        let error = record::Replay::parse(&format!("{{\"recording\":1}}\n{row}")).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
}

fn log_of_refusal() -> String {
    let source = r#"(let a (call "text" {}) (resolve [(defer "shell" {"command": "x"})]))"#;
    record(source, &mut Varied::default()).1
}

/// Allows the first defer and fails the second, whatever they name.
#[derive(Default)]
struct Fickle(usize);
impl Host for Fickle {
    fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
        Ok(Reply::default())
    }
    fn can_defer(&mut self, _: &str, _from_call: bool) -> Result<bool, String> {
        self.0 += 1;
        if self.0 == 1 {
            Ok(true)
        } else {
            Err("second only".into())
        }
    }
}

#[test]
fn a_replay_answers_each_defer_as_its_own_was_answered() {
    let source = r#"(do (defer "read_file" {}) (defer "read_file" {}) 1)"#;
    let (first, log) = record(source, &mut Fickle::default());
    let failure = first.clone().unwrap_err();
    assert_eq!(failure.message, "second only");
    assert_eq!(failure.at, Some((1, 28)));
    let mut replay = record::Replay::parse(&log).unwrap();
    assert_eq!(eval_with(source, &defaults(), &mut replay), first);
    assert_eq!(replay.unused(), 0);
    // a defer the recording does not hold next is a changed program's.
    let mut replay = record::Replay::parse("{\"recording\":1}\n").unwrap();
    let error = eval_with(r#"(do (defer "shell" {}) 1)"#, &defaults(), &mut replay)
        .unwrap_err()
        .message;
    assert!(
        error.contains("the recording ends after 0 events, but the program made defer of shell"),
        "{error}"
    );
    assert!(replay.diverged());
}

#[test]
fn a_recorded_allow_neither_reaches_a_host_nor_outlives_its_run() {
    struct Counted {
        allowed: bool,
        checks: usize,
        calls: usize,
        reads: usize,
    }
    impl Host for Counted {
        fn can_defer(&mut self, name: &str, _from_call: bool) -> Result<bool, String> {
            self.checks += 1;
            Ok(self.allowed && name == "read_file")
        }
        fn call(&mut self, name: &str, _: &str) -> Result<Reply, String> {
            match name {
                "ordinary" => self.calls += 1,
                "read_file" => self.reads += 1,
                _ => panic!("unexpected call: {name}"),
            }
            Ok(Reply::default())
        }
        fn resolve(
            &mut self,
            calls: &[DeferredCall],
            _: usize,
        ) -> Result<Vec<ResolvedReply>, String> {
            calls
                .iter()
                .map(|call| {
                    Ok(ResolvedReply {
                        recipe: call.recipe,
                        reply: self.call(&call.name, &call.arguments)?,
                    })
                })
                .collect()
        }
    }
    let source = r#"(let read (defer "read_file" {}) (do (call "ordinary" {}) (resolve [read])))"#;
    let mut host = Counted {
        allowed: true,
        checks: 0,
        calls: 0,
        reads: 0,
    };
    let (first, log) = record(source, &mut host);
    let first = first.unwrap();
    assert_eq!((host.checks, host.calls, host.reads), (1, 1, 1));
    host.allowed = false;
    let mut replay = record::Replay::parse(&log).unwrap();
    assert_eq!(eval_with(source, &defaults(), &mut replay).unwrap(), first);
    assert_eq!(replay.unused(), 0);
    assert_eq!((host.checks, host.calls, host.reads), (1, 1, 1));
    let error = eval_with(source, &defaults(), &mut host).unwrap_err();
    assert!(error.message.contains("defer supports only"), "{error}");
    assert_eq!((host.checks, host.calls, host.reads), (2, 1, 1));
}

const MAP_READ: &str = "fixture-read";

#[test]
fn automatic_maps_select_by_shape() {
    let read = format!(r#"(call "{MAP_READ}" {{"number":x}})"#);
    let map = format!("(map x [1 2] {read})");
    let cases = [
        ("(map x [1 2] x)".into(), 0),
        (format!("(map x [1 2] [{read} {read}])"), 0),
        (
            format!(r#"(map x [1 2] [(try-call "read_file" {{}}) {read}])"#),
            0,
        ),
        (
            format!(r#"(let tool "{MAP_READ}" (map x [1 2] (call tool {{}})))"#),
            0,
        ),
        (r#"(map x [1 2] (call "read_file" {}))"#.into(), 1),
        (r#"(map x [1 2] (call "fixture-write" {}))"#.into(), 1),
        (format!("(map x [1 2] (if true {read} null))"), 0),
        (format!("(map x [1 2] (if false null {read}))"), 0),
        (format!("(map x [1 2] (and true {read}))"), 0),
        (format!("(map x [1 2] (or false {read}))"), 0),
        (format!("(map x [1 2] (map y [{read}] y))"), 0),
        (format!("(map x [1 2] (filter y [1] {read}))"), 0),
        (format!("(map x [1 2] (reduce a 0 y [1] {read}))"), 0),
        (format!("(map x [1 2] (sort-by y [1] {read}))"), 0),
        (format!("(map x [1 2] (group-by y [1] {read}))"), 0),
        (format!("(map x [1 2] (sum y [1] {read}))"), 0),
        (format!("(map x [1 2] (let x (+ x 1) {read}))"), 0),
        (
            format!(r#"(map x [1 2] (call "{MAP_READ}" (call "read_file" {{}})))"#),
            0,
        ),
        (format!(r#"(if true {map} (defer "read_file" {{}}))"#), 0),
        (format!("(if true {map} (resolve []))"), 0),
        (format!("(map x [1 2] [(resolve []) {read}])"), 0),
        (map.clone(), 1),
        (format!("(defn pure (v) v) (map x [1] (pure {read}))"), 1),
        (format!(r#"(defn f () (defer "read_file" {{}})) {map}"#), 0),
        (format!("(defn f () (resolve [])) {map}"), 0),
        (
            format!(r#"(defn f () (call "fixture-write" {{}})) (map x [1] [(f) {read}])"#),
            0,
        ),
        (
            format!(
                r#"(defn f () (g)) (defn g () (call "fixture-write" {{}})) (map x [1] [(f) {read}])"#
            ),
            0,
        ),
        (format!("(defn batch (x) {map}) (batch 0)"), 1),
    ];
    for (source, expected) in cases {
        let program = Program::compile(&source, &Limits::default()).unwrap();
        assert_eq!(
            program
                .ops
                .iter()
                .filter(|&&op| op == compile::Op::DeferCall)
                .count(),
            expected,
            "{source}"
        );
    }
}

#[test]
fn automatic_maps_handle_empty_arrays_and_keep_call_limit() {
    let map = |items: &str| format!(r#"(map x [{items}] (call "{MAP_READ}" {{}}))"#);
    assert_eq!(ok(&map("")), "[]");
    let mut host = DeferredFake::default();
    let limits = Limits::default();
    assert!(eval_with(&map(&"0 ".repeat(32)), &limits, &mut host).is_ok());
    assert_eq!(host.calls.len(), 32);
    let error = eval_with(&map(&"0 ".repeat(33)), &limits, &mut host).unwrap_err();
    assert_eq!(error.message, calls_exceeded(32, "tool calls"));
    let mixed = format!(r#"(do (call "read_file" {{}}) {})"#, map(&"0 ".repeat(32)));
    let error = eval_with(&mixed, &limits, &mut host).unwrap_err();
    assert!(error.message.contains("32 tool calls"), "{error}");
    assert_eq!(host.calls.len(), 32);
    assert_eq!(host.eager, 1);
}

#[test]
fn automatic_maps_share_the_call_argument_budget() {
    let source = format!(
        r#"(let s (reduce s "x" i (slice (split ",,,,,,,,,,,,,,,,,,,,,," ",") 0 22) (concat s s))
          (do (map x [1] (call "{MAP_READ}" {{}}))
              (call "write_file" {{"a":(concat s (slice s 0 4194295))}})))"#
    );
    let mut host = DeferredFake::default();
    let error = eval_with(&source, &Limits::default(), &mut host).unwrap_err();
    assert_eq!(
        error.message,
        format!("program exceeds {MAX_CALL_ARGUMENTS} call argument bytes")
    );
    assert_eq!(host.calls.len(), 1);
    assert_eq!(host.eager, 0);
}

#[test]
fn explicit_deferred_reads_share_the_call_argument_budget() {
    // The ordinary call leaves one byte. Even {} needs two.
    let large = r#"(call "write_file" {"a":(concat s (slice s 0 4194295))})"#;
    let read = r#"(resolve (defer "read_file" {}))"#;
    for (first, last, eager) in [(read, large, 0), (large, read, 1)] {
        let source = format!(
            r#"(let s (reduce s "x" i (slice (split ",,,,,,,,,,,,,,,,,,,,,," ",") 0 22) (concat s s))
              (do {first} {last}))"#
        );
        let mut host = DeferredFake::default();
        let error = eval_with(&source, &Limits::default(), &mut host).unwrap_err();
        assert_eq!(
            error.message,
            format!("program exceeds {MAX_CALL_ARGUMENTS} call argument bytes")
        );
        assert_eq!(host.eager, eager);
        assert_eq!(host.calls.len(), 1 - eager);
    }
}

#[test]
fn graph_charges_only_materialized_arguments_once() {
    struct Chain;
    impl Host for Chain {
        fn can_defer(&mut self, name: &str, _: bool) -> Result<bool, String> {
            Ok(reads(name))
        }
        fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
            Ok(Reply::default())
        }
        fn resolve_graph(
            &mut self,
            nodes: &[GraphNode],
            _: usize,
            driver: &mut dyn GraphDriver,
        ) -> Result<(), String> {
            for node in nodes {
                let call = driver.materialize(node.recipe)?;
                driver.accept(ResolvedReply {
                    recipe: call.recipe,
                    reply: Reply {
                        data: Data::Value(json!({"path":"x"})),
                        ..Reply::default()
                    },
                })?;
            }
            Ok(())
        }
    }

    // The two demanded calls encode as {} and {"path":"x"}, 14 bytes total.
    let run = |remaining| {
        let tail = MAX_CALL_ARGUMENTS / 2 - r#"{"a":""}"#.len() - remaining;
        let source = format!(
            r#"(let s (reduce s "x" i (slice (split ",,,,,,,,,,,,,,,,,,,,,," ",") 0 22) (concat s s))
                    unused (defer "read_file" {{}})
                    a (defer "read_file" {{}})
                    b (defer "read_file" {{"path":(get a "data" "path")}})
                 (do (call "read_file" {{"a":(concat s (slice s 0 {tail}))}})
                     (resolve b) (resolve (get b "data" "path"))))"#
        );
        eval_with(&source, &defaults(), &mut Chain)
    };
    assert_eq!(run(14).unwrap(), r#""x""#);
    assert_eq!(
        run(13).unwrap_err().message,
        format!("program exceeds {MAX_CALL_ARGUMENTS} call argument bytes")
    );
}

#[test]
fn automatic_maps_reuse_concrete_items() {
    let source = format!(
        r#"(let item (reduce a 0 i [{}] [a a])
          (map x [item] (do (call "{MAP_READ}" {{}}) (len x))))"#,
        "0 ".repeat(20)
    );
    let mut host = DeferredFake::default();
    assert_eq!(
        eval_with(&source, &Limits::default(), &mut host).unwrap(),
        "[2]"
    );
    assert_eq!(host.calls.len(), 1);
}

#[test]
fn automatic_maps_leave_malformed_let_diagnostics_alone() {
    let body = format!(r#"(let (call "{MAP_READ}" {{}}) x)"#);
    let error = eval(&format!("(map x [1] {body})")).unwrap_err();
    assert_eq!(error.at, Some((1, 17)));
    assert!(
        error
            .message
            .contains("(call ...) stands where a name goes"),
        "{error}"
    );
}

#[test]
fn resolve_charges_concrete_siblings_in_shared_arrays() {
    let source = format!(
        r#"(let seed [0 {}] mixed (concat seed [(defer "read_file" {{}})]) tree (reduce a mixed i [{}] [a a]) (resolve tree))"#,
        "0 ".repeat(31),
        "0 ".repeat(5)
    );
    let limits = limited(|l| l.values = 1000);
    let mut host = DeferredFake::default();
    let error = eval_with(&source, &limits, &mut host).unwrap_err();
    assert!(error.message.contains("values"), "{error}");
    assert_eq!(host.batches.len(), 0);
}

#[test]
fn automatic_map_replies_can_exceed_the_explicit_resolve_limit() {
    let body = |tool| format!(r#"(len (get (call "{tool}" {{}}) "text"))"#);
    let source = format!("(map x [{}] {})", "0 ".repeat(32), body(MAP_READ));
    let mut host = DeferredFake {
        reply_text: "x".repeat(300 << 10),
        ..DeferredFake::default()
    };
    assert_eq!(
        eval_with(&source, &defaults(), &mut host).unwrap(),
        format!("[{}307200]", "307200,".repeat(31))
    );
    assert_eq!(host.batches.len(), 1);
}

#[test]
fn unused_map_alternatives_do_not_spend_steps() {
    // Keep the value budget out of the way in both the loop and function.
    let rows = " rows (concat rows rows)".repeat(17);
    let map = r#"(len (map x empty (call "read_file" {"path":x})))"#;
    let direct = format!("(let rows [0]{rows} empty [] (sum i rows {map}))");
    let in_function = format!("(defn f (empty) {map}) (let rows [0]{rows} (sum i rows (f [])))");
    let limits = limited(|l| l.steps = 4_500_000);
    for source in [direct, in_function] {
        assert_eq!(
            eval_with(&source, &limits, &mut Fake::default()).unwrap(),
            "0"
        );
    }
}

#[test]
fn generated_map_code_does_not_require_more_instruction_room() {
    let source = r#"(do (map x [1] (call "fixture-read" {})) 42)"#;
    let limits = limited(|l| l.instructions = 13);
    let mut host = DeferredFake::default();
    assert_eq!(eval_with(source, &limits, &mut host).unwrap(), "42");
    assert_eq!(host.eager, 1);
}

#[test]
fn automatic_map_uses_serial_calls_at_the_depth_limit() {
    let source = format!(
        r#"(let item (reduce a 0 i [{}] [a]) (map x [item] (do (call "{MAP_READ}" {{}}) (len x))))"#,
        "0 ".repeat(127)
    );
    let mut host = DeferredFake::default();
    assert_eq!(eval_with(&source, &defaults(), &mut host).unwrap(), "[1]");
    assert_eq!(host.eager, 1);
}

#[test]
fn serial_map_recording_replays_after_extracting_tool_name() {
    let literal = r#"(map x [1 2] (call "json" {"x":x}))"#;
    let bound = r#"(let tool "json" (map x [1 2] (call tool {"x":x})))"#;
    let (original, log) = record(literal, &mut Varied::default());
    let mut replay = record::Replay::parse(&log).unwrap();
    assert_eq!(
        eval_with(bound, &defaults(), &mut replay).unwrap(),
        original.unwrap()
    );
    assert_eq!(replay.unused(), 0);
}
