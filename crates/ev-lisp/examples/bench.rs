//! Interpreter benchmarks over synthetic host data.
//!
//! `cargo run --release -p ev-lisp --example bench [workload] [runs]`
//!
//! Prints the median and minimum time per run of each workload, and the
//! median time to compile it. One named workload with a run count suits
//! `perf stat`.

use ev_lisp::{Data, Host, Limits, Program, Reply};
use std::fmt::Write as _;
use std::hint::black_box;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

struct Rows(String);
impl Host for Rows {
    fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
        Ok(Reply {
            text: String::new(),
            data: Data::Json(self.0.clone()),
        })
    }
}

fn rows(n: usize) -> String {
    let mut out = String::from("[");
    for i in 0..n {
        if i > 0 {
            out.push(',');
        }
        let status = ["paid", "open", "void"][i % 3];
        let _ = write!(
            out,
            r#"{{"id":{i},"status":"{status}","amount":{}.25,"customer":"customer-{}","tags":["a","b"]}}"#,
            i % 97,
            i % 13
        );
    }
    out.push(']');
    out
}

const ROWS: &str = r#"(get (call "rows" (object)) "data")"#;

fn workloads() -> Vec<(&'static str, String, usize)> {
    vec![
        (
            "filter_sum_1200",
            format!(
                r#"(reduce t 0 r (filter r {ROWS} (= (get r "status") "paid")) (+ t (get r "amount")))"#
            ),
            1200,
        ),
        ("parse_10k", format!("(len {ROWS})"), 10_000),
        (
            "project_1200",
            format!(r#"(map r {ROWS} (object "id" (get r "id") "who" (get r "customer")))"#),
            1200,
        ),
        (
            "top_1200",
            format!(
                r#"(map r (slice (sort-by r {ROWS} (- 0 (get r "amount"))) 0 10) (get r "id"))"#
            ),
            1200,
        ),
        (
            "group_1200",
            format!(
                r#"(let rows {ROWS}
                     (map s (list "paid" "open" "void")
                       (object "status" s
                               "count" (len (filter r rows (= (get r "status") s)))
                               "total" (reduce t 0 r rows (if (= (get r "status") s) (+ t (get r "amount")) t)))))"#
            ),
            1200,
        ),
        (
            "compute",
            "(reduce t 0 a (map i (list 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20) i) \
             (+ t (reduce u 0 b (map j (list 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20) j) \
             (+ u (reduce v 0 c (list 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20) (+ v (* a (+ b c))))))))"
                .into(),
            0,
        ),
        (
            "assoc_inline",
            format!(r#"(len (reduce a {{}} r {ROWS} (assoc a (str (get r "id")) 1)))"#),
            4000,
        ),
        (
            "assoc_function",
            format!(r#"(defn add (o k) (assoc o k 1)) (len (reduce a {{}} r {ROWS} (add a (str (get r "id")))))"#),
            1200,
        ),
        (
            "calls",
            "(defn fib (n) (if (< n 2) n (+ (fib (- n 1)) (fib (- n 2))))) (fib 20)".into(),
            0,
        ),
    ]
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let only = args.get(1).filter(|a| *a != "all");
    let runs: usize = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(200);
    let cancel = AtomicBool::new(false);
    for (name, source, n) in workloads() {
        if only.is_some_and(|only| only != name) {
            continue;
        }
        let program = Program::compile(&source, &Limits::default()).expect("compiles");
        let mut host = Rows(rows(n));
        let output = program.run(&mut host, &cancel).expect("runs");
        let mut times = Vec::with_capacity(runs);
        for _ in 0..runs {
            let start = Instant::now();
            black_box(program.run(&mut host, &cancel).expect("runs"));
            times.push(start.elapsed());
        }
        times.sort();
        let mut compiles = Vec::with_capacity(runs);
        for _ in 0..runs {
            let start = Instant::now();
            black_box(Program::compile(black_box(&source), &Limits::default()).expect("compiles"));
            compiles.push(start.elapsed());
        }
        compiles.sort();
        println!(
            "{name:16} median {:>9.1} us  min {:>9.1} us  compile {:>6.2} us  output {} bytes",
            times[runs / 2].as_secs_f64() * 1e6,
            times[0].as_secs_f64() * 1e6,
            compiles[runs / 2].as_secs_f64() * 1e6,
            output.len()
        );
    }
}
