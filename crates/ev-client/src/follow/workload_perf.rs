use std::fmt::Write as _;
use std::hint::black_box;
use std::io::BufReader;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::lines;
use crate::Error;

#[derive(Deserialize)]
struct Update {
    id: String,
    kind: String,
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_workload_follow_lines() {
    for (count, capacity, large_bytes) in [
        (1, 8192, 0),
        (256, 8192, 0),
        (256, 1, 0),
        (256, 8192, 8192),
        (256, 8192, 1 << 20),
    ] {
        let mut text = String::new();
        if large_bytes > 0 {
            write!(
                text,
                "{{\"id\":\"{}\",\"kind\":\"update\"}}\r\n",
                "x".repeat(large_bytes)
            )
            .unwrap();
        }
        for _ in usize::from(large_bytes > 0)..count {
            text.push_str("{\"id\":\"session-1\",\"kind\":\"update\"}\r\n");
        }
        let run = || {
            let mut seen = 0;
            let ended = lines(
                BufReader::with_capacity(capacity, text.as_bytes()),
                "fixture",
                &mut |line| {
                    serde_json::from_str::<Update>(line)
                        .map(Some)
                        .map_err(|error| Error::Decode(error.to_string()))
                },
                &mut |update| {
                    black_box((&update.id, &update.kind));
                    seen += 1;
                    ControlFlow::Continue(())
                },
            );
            assert!(ended.is_err());
            assert_eq!(seen, count);
        };
        run();
        let until = Instant::now() + Duration::from_millis(150);
        let start = Instant::now();
        let mut ops = 0u64;
        while Instant::now() < until {
            run();
            ops += 1;
        }
        let elapsed = start.elapsed().as_nanos();
        println!(
            "EV_BENCH {}",
            serde_json::json!({
                "workload": format!("viewer.client.follow.lines{count}.capacity{capacity}.large{large_bytes}"),
                "input_bytes": text.len(), "ops": ops, "ns_total": elapsed,
                "ns_per_op": elapsed / u128::from(ops),
            })
        );
    }
}
