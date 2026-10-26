//! Many children at once: a few shared threads launch them and observe
//! them, and a child's result reaches its parent when the child records
//! it, not at the next sweep.
use super::*;

/// The parent asks for `children` subagents, then answers; each child
/// waits for `release`, then answers.
#[derive(Clone)]
struct Fanout {
    children: usize,
    release: Arc<AtomicBool>,
    started: Arc<std::sync::atomic::AtomicUsize>,
}
impl RuntimeFactory for Fanout {
    fn provider(&self, settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(FanoutTurn {
            child: settings.model == "child",
            fanout: self.clone(),
        }))
    }
}
struct FanoutTurn {
    child: bool,
    fanout: Fanout,
}
impl Provider for FanoutTurn {
    fn model(&self) -> &'static str {
        "fanout"
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        _progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        let reply = |text: &str, tool_calls| Response {
            message: Message {
                role: "assistant".into(),
                text: text.into(),
                tool_calls,
                ..Message::default()
            },
            ..Response::default()
        };
        if self.child {
            self.fanout.started.fetch_add(1, Ordering::AcqRel);
            while !self.fanout.release.load(Ordering::Acquire) {
                if cancel.load(Ordering::Acquire) {
                    return Err(Error::Cancelled);
                }
                thread::sleep(Duration::from_millis(2));
            }
            return Ok(reply("child result", Vec::new()));
        }
        if request.messages.iter().any(|m| !m.tool_calls.is_empty()) {
            return Ok(reply("parent done", Vec::new()));
        }
        let calls = (0..self.fanout.children)
            .map(|n| ToolCall {
                id: format!("call_{n}"),
                name: "subagent".into(),
                arguments: json!({"task": format!("part {n}"), "provider": "test", "model": "child"}),
            })
            .collect();
        Ok(reply("", calls))
    }
}

fn time(record: &Value) -> chrono::DateTime<chrono::FixedOffset> {
    chrono::DateTime::parse_from_rfc3339(text(record, "time")).unwrap()
}

#[test]
fn shared_threads_launch_and_observe_many_children() {
    let (parents, children) = (3, crate::delegation::MAX_ACTIVE_CHILDREN);
    let fanout = Fanout {
        children,
        release: Arc::default(),
        started: Arc::default(),
    };
    let root = std::env::temp_dir().join(format!("ev-followers-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(fanout.clone()));
    let manager = Manager::open(config).unwrap();
    let sessions: Vec<_> = (0..parents)
        .map(|_| {
            let session = manager
                .create(
                    &new_id(),
                    root.to_str().unwrap(),
                    vec![],
                    Settings {
                        provider: "test".into(),
                        model: "parent".into(),
                        permissions: "full-access".into(),
                        ..Settings::default()
                    },
                    None,
                )
                .unwrap();
            session.submit("client", input("fan out")).unwrap();
            session
        })
        .collect();
    let total = parents * children;
    let until = Instant::now() + Duration::from_secs(30);
    while fanout.started.load(Ordering::Acquire) < total {
        assert!(Instant::now() < until, "the children never all started");
        thread::sleep(Duration::from_millis(5));
    }
    let until = Instant::now() + Duration::from_secs(10);
    while manager.followers.census().1 < total {
        assert!(Instant::now() < until, "{:?}", manager.followers.census());
        thread::sleep(Duration::from_millis(5));
    }
    // every child runs and is followed, on a bounded number of threads.
    let (peak, followed) = manager.followers.census();
    assert_eq!(followed, total);
    assert!(peak <= crate::delegation::FOLLOW_WORKERS, "{peak}");
    fanout.release.store(true, Ordering::Release);
    let until = Instant::now() + Duration::from_secs(30);
    for session in &sessions {
        while !lock(&session.inner)
            .state
            .view
            .delegations
            .iter()
            .filter(|d| d.delivered)
            .count()
            .eq(&children)
        {
            assert!(Instant::now() < until, "results were not delivered");
            thread::sleep(Duration::from_millis(5));
        }
    }
    // each result reached its parent soon after the child recorded it.
    let mut delays = Vec::new();
    for session in &sessions {
        for event in session.events() {
            let update = &event["delegation"];
            if text(&event, "type") != "delegation" || text(update, "status") != "done" {
                continue;
            }
            let child = manager.get(text(update, "child")).unwrap();
            let ended = child
                .events()
                .into_iter()
                .rfind(|e| text(e, "type") == "turn.end")
                .unwrap();
            delays.push((time(&event) - time(&ended)).to_std().unwrap_or_default());
        }
    }
    assert_eq!(delays.len(), total);
    delays.sort();
    let median = delays[delays.len() / 2];
    assert!(median < Duration::from_millis(500), "{median:?} {delays:?}");
    assert_eq!(manager.followers.census().1, 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn shutdown_drops_launches_still_waiting() {
    let fanout = Fanout {
        children: crate::delegation::MAX_ACTIVE_CHILDREN,
        release: Arc::default(),
        started: Arc::default(),
    };
    let root = std::env::temp_dir().join(format!("ev-followers-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(fanout.clone()));
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "parent".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    session.submit("client", input("fan out")).unwrap();
    wait(|| fanout.started.load(Ordering::Acquire) > 0);
    let start = Instant::now();
    manager.shutdown().unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    // no delegation ended for the shutdown: they resume on the next load.
    let ended = session
        .events()
        .iter()
        .filter(|e| text(e, "type") == "delegation" && text(&e["delegation"], "status") == "error")
        .count();
    assert_eq!(ended, 0);
    fs::remove_dir_all(root).unwrap();
}
