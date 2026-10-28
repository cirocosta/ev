//! Provider calls on the shared runtime: cancellation reaches a call
//! waiting for a reply or in the middle of a stream, and many calls
//! stream at once.
use super::*;
use std::sync::atomic::AtomicBool;

/// What the fixture endpoint does with each request.
#[derive(Clone, Copy)]
enum Reply {
    /// Streams this many text deltas, then finishes.
    Stream(usize),
    /// Streams this many deltas, then sends nothing more until stopped.
    Stall(usize),
}

/// A chat endpoint that serves each connection on its own thread.
struct Endpoint {
    url: String,
    stop: Arc<AtomicBool>,
    accept: Option<std::thread::JoinHandle<()>>,
}
impl Endpoint {
    fn start(reply: Reply) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let stop = Arc::new(AtomicBool::new(false));
        let accept = std::thread::spawn({
            let stop = stop.clone();
            move || {
                let mut connections = Vec::new();
                while !stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let stop = stop.clone();
                            connections.push(std::thread::spawn(move || {
                                serve(stream, reply, &stop);
                            }));
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(1)),
                    }
                }
                for connection in connections {
                    let _ = connection.join();
                }
            }
        });
        Self {
            url,
            stop,
            accept: Some(accept),
        }
    }
}
impl Endpoint {
    /// Ends stalled streams when dropped. Made inside a thread scope
    /// before any assertion, it lets a failed one end the calls the scope
    /// then joins, which would otherwise wait on their streams forever.
    fn unstall_on_drop(&self) -> Unstall<'_> {
        Unstall(&self.stop)
    }
}
struct Unstall<'a>(&'a AtomicBool);
impl Drop for Unstall<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}
fn serve(mut stream: TcpStream, reply: Reply, stop: &AtomicBool) {
    read_request(&mut stream);
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let (deltas, stall) = match reply {
        Reply::Stream(n) => (n, false),
        Reply::Stall(n) => (n, true),
    };
    for _ in 0..deltas {
        let delta =
            event(json!({"choices":[{"index":0,"delta":{"content":"x"},"finish_reason":null}]}));
        if stream.write_all(delta.as_bytes()).is_err() {
            return;
        }
    }
    if stall {
        // until the call goes away or the test ends.
        stream
            .set_read_timeout(Some(Duration::from_millis(10)))
            .unwrap();
        let mut byte = [0];
        while !stop.load(Ordering::Acquire) {
            match stream.read(&mut byte) {
                Ok(0) => return,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(_) => return,
            }
        }
        return;
    }
    let _ = stream.write_all(
        (event(json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}))
            + "data: [DONE]\n\n")
            .as_bytes(),
    );
}
fn request() -> Request {
    Request {
        messages: vec![Arc::new(Message {
            role: "user".into(),
            text: "hello".into(),
            ..Message::default()
        })],
        single_attempt: true,
        ..Request::default()
    }
}

/// How long a call takes to return after its cancel flag is set by
/// `cancel`, which runs once the endpoint has streamed `streamed` deltas.
fn cancel_latency(streamed: usize, cancel: fn(&AtomicBool)) -> Duration {
    let endpoint = Endpoint::start(Reply::Stall(streamed));
    let provider = chat(endpoint.url.clone());
    let flag = AtomicBool::new(false);
    let (seen, observed) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let _unstall = endpoint.unstall_on_drop();
        let flag = &flag;
        let caller = scope.spawn(move || {
            let mut deltas = 0;
            let result = provider.complete(&request(), flag, &mut |progress| {
                if matches!(progress, Progress::Text(_)) {
                    deltas += 1;
                    if deltas == streamed {
                        let _ = seen.send(());
                    }
                }
            });
            (result, Instant::now())
        });
        if streamed > 0 {
            observed.recv_timeout(Duration::from_secs(5)).unwrap();
        } else {
            // the request is out; no reply comes.
            std::thread::sleep(Duration::from_millis(100));
        }
        let start = Instant::now();
        cancel(flag);
        let (result, returned) = caller.join().unwrap();
        assert!(
            matches!(result, Err(Error::Cancelled)),
            "{:?}",
            result.map(|r| r.message.text)
        );
        returned.duration_since(start)
    })
}
fn signal(flag: &AtomicBool) {
    flag.store(true, Ordering::Release);
    crate::wake_cancelled();
}
fn silent(flag: &AtomicBool) {
    flag.store(true, Ordering::Release);
}

#[test]
fn a_signalled_cancel_ends_a_waiting_or_streaming_call_at_once() {
    for streamed in [0, 3] {
        let latency = cancel_latency(streamed, signal);
        assert!(
            latency < Duration::from_millis(100),
            "{streamed}: {latency:?}"
        );
    }
}
#[test]
fn a_cancel_without_a_signal_ends_a_call_by_the_recheck() {
    // another test's signal wakes every call; measure a run without one.
    for _ in 0..10 {
        let wakes = crate::WAKES.load(Ordering::Acquire);
        let latency = cancel_latency(3, silent);
        if crate::WAKES.load(Ordering::Acquire) != wakes {
            continue;
        }
        assert!(
            latency < crate::RECHECK + Duration::from_millis(250),
            "{latency:?}"
        );
        return;
    }
    panic!("every run saw another test's signal");
}
#[test]
fn many_calls_stream_at_once_on_the_shared_runtime() {
    let endpoint = Endpoint::start(Reply::Stream(50));
    let texts: Vec<String> = std::thread::scope(|scope| {
        let calls: Vec<_> = (0..64)
            .map(|_| {
                let url = endpoint.url.clone();
                scope.spawn(move || {
                    chat(url)
                        .complete(&request(), &AtomicBool::new(false), &mut |_| {})
                        .unwrap()
                        .message
                        .text
                })
            })
            .collect();
        calls.into_iter().map(|c| c.join().unwrap()).collect()
    });
    assert!(texts.iter().all(|t| t == &"x".repeat(50)));
}
#[test]
fn cancelling_some_calls_leaves_the_others_streaming() {
    let endpoint = Endpoint::start(Reply::Stall(1));
    let flags: Vec<_> = (0..16).map(|_| AtomicBool::new(false)).collect();
    std::thread::scope(|scope| {
        let _unstall = endpoint.unstall_on_drop();
        let calls: Vec<_> = flags
            .iter()
            .map(|flag| {
                let url = endpoint.url.clone();
                scope.spawn(move || chat(url).complete(&request(), flag, &mut |_| {}))
            })
            .collect();
        std::thread::sleep(Duration::from_millis(200));
        let start = Instant::now();
        for flag in flags.iter().step_by(2) {
            signal(flag);
        }
        let mut pending = Vec::new();
        for (index, call) in calls.into_iter().enumerate() {
            if index % 2 == 0 {
                assert!(matches!(call.join().unwrap(), Err(Error::Cancelled)));
            } else {
                pending.push(call);
            }
        }
        assert!(start.elapsed() < Duration::from_millis(200));
        // the rest still wait on their streams.
        std::thread::sleep(Duration::from_millis(100));
        assert!(pending.iter().all(|call| !call.is_finished()));
        for flag in flags.iter().skip(1).step_by(2) {
            signal(flag);
        }
        for call in pending {
            assert!(matches!(call.join().unwrap(), Err(Error::Cancelled)));
        }
    });
}

/// `cargo test --release -p ev-provider --lib -- --ignored --nocapture
/// bench_provider_concurrent_streams`
#[test]
#[ignore = "manual performance comparison"]
fn bench_provider_concurrent_streams() {
    let endpoint = Endpoint::start(Reply::Stream(2000));
    for calls in [1, 16, 64, 256] {
        let start = Instant::now();
        let times: Vec<Duration> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..calls)
                .map(|_| {
                    let url = endpoint.url.clone();
                    scope.spawn(move || {
                        let start = Instant::now();
                        let response = chat(url)
                            .complete(&request(), &AtomicBool::new(false), &mut |_| {})
                            .unwrap();
                        assert_eq!(response.message.text.len(), 2000);
                        start.elapsed()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let wall = start.elapsed();
        let mut sorted = times;
        sorted.sort();
        let rank = |p: usize| sorted[(sorted.len() * p).div_ceil(100).max(1) - 1];
        println!(
            "calls {calls:>4}  wall {wall:>10.2?}  p50 {:>10.2?}  p99 {:>10.2?}",
            rank(50),
            rank(99)
        );
    }
}
