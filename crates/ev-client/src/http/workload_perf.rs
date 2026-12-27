use std::fmt::Write as _;
use std::hint::black_box;
use std::io::Cursor;
use std::time::{Duration, Instant};

use super::{Framing, read_headers, read_status};

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_workload_http_metadata() {
    for (count, value_bytes) in [(1, 8), (32, 64), (1, 8192)] {
        let mut text = "HTTP/1.1 200 OK\r\nContent-Length: 42\r\nETag: fixture\r\n".to_string();
        for _ in 0..count {
            write!(text, "X-Extra: {}\r\n", "x".repeat(value_bytes)).unwrap();
        }
        text.push_str("\r\n");
        let run = || {
            let mut reader = Cursor::new(text.as_bytes());
            assert_eq!(read_status(&mut reader).unwrap(), 200);
            let headers = read_headers(&mut reader).unwrap();
            assert!(matches!(headers.framing, Framing::Length(42)));
            black_box(headers);
        };
        run();
        let until = Instant::now() + Duration::from_millis(150);
        let start = Instant::now();
        let mut ops = 0u64;
        while Instant::now() < until {
            for _ in 0..32 {
                run();
            }
            ops += 32;
        }
        let elapsed = start.elapsed().as_nanos();
        println!(
            "EV_BENCH {}",
            serde_json::json!({
                "workload": format!("viewer.client.http.headers{count}.value_bytes{value_bytes}"),
                "input_bytes": text.len(), "ops": ops, "ns_total": elapsed,
                "ns_per_op": elapsed / u128::from(ops),
            })
        );
    }
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_workload_request_write() {
    use super::{Body, Conn, Exchange, Head, Source};
    use std::io;
    use std::os::unix::net::UnixStream;

    let head = Head {
        method: "POST",
        path: "/fixture",
        client: "bench",
        unless: None,
    };
    for size in [64, 4096, 65536] {
        let bytes = vec![b'a'; size];
        let mut body = Body {
            content_type: "application/json",
            source: Source::Bytes(&bytes),
            progress: &mut |_| {},
        };
        let (socket, mut peer) = UnixStream::pair().unwrap();
        let drain = std::thread::spawn(move || io::copy(&mut peer, &mut io::sink()).unwrap());
        let wait = Duration::from_secs(5);
        let mut exchange = Exchange::new(Conn::Unix(socket), None, None, (wait, wait));
        let start = Instant::now();
        let ops = 4096;
        for _ in 0..ops {
            exchange.write(&head, Some(&mut body)).unwrap();
        }
        let ns = start.elapsed().as_nanos();
        drop(exchange);
        assert!(drain.join().unwrap() > (size * ops) as u64);
        println!(
            "EV_BENCH {}",
            serde_json::json!({"workload":format!("client.http.request_write.bytes{size}"), "ops":ops,"input_bytes":size,"ns_total":ns,"ns_per_op":ns/ops as u128})
        );
    }
}
