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

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_workload_pooled_machine_list() {
    use crate::Client;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;

    const CLIENTS: usize = 4;
    const ROUNDS: usize = 4096;
    let mut samples = thread::scope(|scope| {
        let mut callers = Vec::new();
        for _ in 0..CLIENTS {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            scope.spawn(move || {
                let mut conn = BufReader::new(listener.accept().unwrap().0);
                conn.get_ref()
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut line = String::new();
                for _ in 0..=ROUNDS {
                    loop {
                        line.clear();
                        assert_ne!(conn.read_line(&mut line).unwrap(), 0);
                        if line == "\r\n" {
                            break;
                        }
                    }
                    conn.get_mut()
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]")
                        .unwrap();
                }
            });
            callers.push(scope.spawn(move || {
                let client = Client::from_url(&url, "fixture").unwrap();
                let mut times = Vec::with_capacity(ROUNDS);
                assert_eq!(client.list().unwrap().len(), 0);
                for _ in 0..ROUNDS {
                    let start = Instant::now();
                    assert_eq!(client.list().unwrap().len(), 0);
                    times.push(start.elapsed().as_nanos());
                }
                times
            }));
        }
        callers
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect::<Vec<_>>()
    });
    samples.sort_unstable();
    let q = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1];
    println!(
        "EV_BENCH {}",
        serde_json::json!({"workload":"client.http.pooled_machine_list","clients":CLIENTS,"ops":samples.len(),"p50_ns":q(50usize),"p95_ns":q(95),"p99_ns":q(99),"max_ns":q(100)})
    );
}
