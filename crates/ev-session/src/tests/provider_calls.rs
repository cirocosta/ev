//! Turns whose provider call streams from a loopback endpoint that stalls:
//! an interrupt or a shutdown ends the call through its signal, without
//! waiting for the provider's recheck.
use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicUsize;

/// A chat endpoint that streams one delta to each call and then waits.
struct Stalling {
    url: String,
    streaming: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    accept: Option<thread::JoinHandle<()>>,
}
impl Stalling {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let streaming = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let accept = thread::spawn({
            let (streaming, stop) = (streaming.clone(), stop.clone());
            move || {
                let mut connections = Vec::new();
                while !stop.load(Ordering::Acquire) {
                    if let Ok((stream, _)) = listener.accept() {
                        let (streaming, stop) = (streaming.clone(), stop.clone());
                        connections.push(thread::spawn(move || stall(stream, &streaming, &stop)));
                    } else {
                        thread::sleep(Duration::from_millis(1));
                    }
                }
                for connection in connections {
                    let _ = connection.join();
                }
            }
        });
        Self {
            url,
            streaming,
            stop,
            accept: Some(accept),
        }
    }
}
impl Drop for Stalling {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}
fn stall(mut stream: TcpStream, streaming: &AtomicUsize, stop: &AtomicBool) {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(10)))
        .unwrap();
    let mut request = Vec::new();
    let mut buffer = [0; 4096];
    // the body follows the head; the call waits for the reply, not for this.
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) => return,
            Ok(n) => request.extend_from_slice(&buffer[..n]),
            Err(_) if !stop.load(Ordering::Acquire) => {}
            Err(_) => return,
        }
    }
    let delta = r#"{"choices":[{"index":0,"delta":{"content":"partial"},"finish_reason":null}]}"#;
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {delta}\n\n"
    );
    if stream.write_all(reply.as_bytes()).is_err() {
        return;
    }
    streaming.fetch_add(1, Ordering::AcqRel);
    while !stop.load(Ordering::Acquire) {
        match stream.read(&mut buffer) {
            Ok(0) => return,
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return,
        }
    }
}

/// Makes each turn's provider a chat connection to `url`.
struct Endpoint(String);
impl RuntimeFactory for Endpoint {
    fn provider(&self, _: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(ev_provider::chat::Chat::new(
            ev_provider::chat::Config::new(
                "loopback".into(),
                "test-model".into(),
                self.0.clone(),
                Arc::new(|| Ok("key".into())),
            ),
        )?))
    }
}

fn streaming_sessions(count: usize) -> (Stalling, PathBuf, Manager, Vec<Arc<Session>>) {
    let endpoint = Stalling::start();
    let root = std::env::temp_dir().join(format!("ev-provider-calls-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(Endpoint(endpoint.url.clone())));
    let manager = Manager::open(config).unwrap();
    let sessions: Vec<_> = (0..count)
        .map(|_| {
            let session = manager
                .create(
                    &new_id(),
                    root.to_str().unwrap(),
                    vec![],
                    settings_for_test(),
                    None,
                )
                .unwrap();
            session.submit("client", input("stream")).unwrap();
            session
        })
        .collect();
    let until = Instant::now() + Duration::from_secs(10);
    while endpoint.streaming.load(Ordering::Acquire) < count {
        assert!(Instant::now() < until, "the calls never streamed");
        thread::sleep(Duration::from_millis(2));
    }
    (endpoint, root, manager, sessions)
}
fn ended(session: &Session) -> bool {
    let owner = lock(&session.inner);
    owner.state.turn.is_none() && owner.cancel.is_none()
}

#[test]
fn an_interrupt_ends_a_streaming_provider_call_at_once() {
    let (_endpoint, root, manager, sessions) = streaming_sessions(1);
    let session = &sessions[0];
    let start = Instant::now();
    session.interrupt("client", "").unwrap();
    while !ended(session) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the turn never ended"
        );
        thread::sleep(Duration::from_millis(1));
    }
    // well under the provider's recheck, so the signal ended it.
    let latency = start.elapsed();
    assert!(latency < Duration::from_millis(150), "{latency:?}");
    let end = session
        .events()
        .into_iter()
        .rfind(|e| text(e, "type") == "turn.end")
        .unwrap();
    assert_eq!(text(&end["turn_end"], "status"), "interrupted", "{end}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn shutdown_ends_provider_calls_in_flight() {
    let (_endpoint, root, manager, sessions) = streaming_sessions(8);
    let start = Instant::now();
    manager.shutdown().unwrap();
    let latency = start.elapsed();
    assert!(sessions.iter().all(|s| ended(s)));
    assert!(latency < Duration::from_millis(500), "{latency:?}");
    fs::remove_dir_all(root).unwrap();
}

/// Answers a turn's first call with a diagram that does not render; the
/// repair call that follows streams from `url`, which stalls.
struct BrokenDiagram {
    url: String,
    calls: Arc<AtomicUsize>,
}
impl RuntimeFactory for BrokenDiagram {
    fn provider(&self, _: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(BrokenDiagramTurn {
            calls: self.calls.clone(),
            repair: Endpoint(self.url.clone()).provider(&Settings::default())?,
        }))
    }
}
struct BrokenDiagramTurn {
    calls: Arc<AtomicUsize>,
    repair: Box<dyn Provider>,
}
impl Provider for BrokenDiagramTurn {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        if self.calls.fetch_add(1, Ordering::AcqRel) > 0 {
            return self.repair.complete(request, cancel, progress);
        }
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                text: "```svg\n<svg><unclosed>\n```".into(),
                ..Message::default()
            },
            ..Response::default()
        })
    }
}

#[test]
fn an_interrupt_ends_a_diagram_repair_call_at_once() {
    let endpoint = Stalling::start();
    let root = std::env::temp_dir().join(format!("ev-provider-calls-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(BrokenDiagram {
        url: endpoint.url.clone(),
        calls: Arc::default(),
    }));
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            settings_for_test(),
            None,
        )
        .unwrap();
    session.submit("client", input("draw")).unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while endpoint.streaming.load(Ordering::Acquire) < 1 {
        assert!(Instant::now() < until, "the repair never streamed");
        thread::sleep(Duration::from_millis(2));
    }
    let start = Instant::now();
    session.interrupt("client", "").unwrap();
    while !ended(&session) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the turn never ended"
        );
        thread::sleep(Duration::from_millis(1));
    }
    let latency = start.elapsed();
    assert!(latency < Duration::from_millis(150), "{latency:?}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// A model whose every checkpoint alone exceeds its compaction threshold.
#[derive(Clone)]
struct OversizedCheckpoints {
    script: Script,
    compactions: Arc<Mutex<usize>>,
}
impl Provider for OversizedCheckpoints {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn context_budget(&self) -> Option<(usize, usize)> {
        Some((1 << 20, 20_000))
    }
    fn compact(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        *lock(&self.compactions) += 1;
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                text: "c".repeat(180_000),
                ..Message::default()
            },
            ..Response::default()
        })
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        self.script.complete(request, cancel, progress)
    }
}
impl RuntimeFactory for OversizedCheckpoints {
    fn provider(&self, _: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}

#[test]
fn a_checkpoint_over_the_threshold_does_not_compact_every_exchange() {
    let exchanges = (0..20)
        .map(|index| Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: format!("call{index}"),
                name: "no_such_tool".into(),
                arguments: json!({}),
            }],
            ..Message::default()
        })
        .collect();
    let model = OversizedCheckpoints {
        script: Script::new(exchanges),
        compactions: Arc::default(),
    };
    let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(model.clone()));
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "test-model".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    session
        .submit("client", input(&"x".repeat(180_000)))
        .unwrap();
    done(&session);
    // the first compaction frees the input; the rest would free next to nothing.
    assert_eq!(*lock(&model.compactions), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
