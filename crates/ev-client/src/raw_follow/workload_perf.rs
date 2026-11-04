use std::fmt::Write as _;
use std::hint::black_box;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{Signal, raw_frame, signal_frame};

/// The terminal's former path: copy each line, parse a Value for the
/// follow's checks, then convert that Value into an event.
fn decode_twice(chunk: &[u8], line: &mut Vec<u8>) -> usize {
    let mut seen = 0;
    for part in chunk.split_inclusive(|byte| *byte == b'\n') {
        line.extend_from_slice(part);
        let (value, head) = raw_frame(line).unwrap();
        let event: ev_protocol::Event = serde_json::from_value(value).unwrap();
        black_box((Box::new(event), head.seq));
        seen += 1;
        line.clear();
    }
    seen
}
fn decode_once(chunk: &[u8]) -> usize {
    let mut seen = 0;
    for part in chunk.split_inclusive(|byte| *byte == b'\n') {
        let (signal, head) = signal_frame(part).unwrap();
        assert!(matches!(signal, Signal::Event(_)));
        black_box((signal, head.seq));
        seen += 1;
    }
    seen
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_workload_follow_decode() {
    let time = "2026-01-01T00:00:00Z";
    let mut text = String::new();
    let mut messages = String::new();
    for i in 0..256 {
        writeln!(
            text,
            r#"{{"type":"text","time":"{time}","text":{{"turn":"t1","offset":{},"delta":"streamed words {i} "}}}}"#,
            i * 18
        )
        .unwrap();
        let arguments: Value =
            serde_json::json!({"command": format!("cargo test -p crate{i}"), "yield_ms": 1000});
        writeln!(
            messages,
            r#"{{"seq":{},"type":"message","time":"{time}","message":{{"role":"assistant","text":"{}","tool_calls":[{{"id":"call{i}","name":"shell","arguments":{arguments}}}]}}}}"#,
            i + 1,
            "a sentence of assistant reply text. ".repeat(12)
        )
        .unwrap();
    }
    for (name, chunk) in [("text256", &text), ("message256", &messages)] {
        let chunk = chunk.as_bytes();
        let mut line = Vec::new();
        let measure = |path: &str, run: &mut dyn FnMut(&[u8]) -> usize| {
            assert_eq!(run(chunk), 256);
            let until = Instant::now() + Duration::from_millis(300);
            let start = Instant::now();
            let mut ops = 0u64;
            while Instant::now() < until {
                run(chunk);
                ops += 1;
            }
            let elapsed = start.elapsed().as_nanos();
            println!(
                "EV_BENCH {}",
                serde_json::json!({
                    "workload": format!("client.follow.decode.{name}.{path}"),
                    "input_bytes": chunk.len(), "ops": ops, "ns_total": elapsed,
                    "ns_per_op": elapsed / u128::from(ops),
                })
            );
        };
        measure("twice", &mut |chunk| decode_twice(chunk, &mut line));
        measure("once", &mut decode_once);
    }
}
